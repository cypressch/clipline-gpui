mod native;
pub(super) use native::visit_names;
use super::manifest::validate_relative;
use std::{
    ffi::OsStr,
    fs::{File, OpenOptions},
    io,
    os::windows::{fs::{MetadataExt, OpenOptionsExt}, io::AsRawHandle},
    path::{Component, Path, PathBuf, Prefix},
};
use windows::Win32::{Foundation::HANDLE, Storage::FileSystem::*};

const REPARSE: u32 = FILE_ATTRIBUTE_REPARSE_POINT.0;
const DIRECTORY: u32 = FILE_ATTRIBUTE_DIRECTORY.0;
// 允许向目录添加条目，不共享删除以固定已打开的祖先。
const SHARE: u32 = FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0;
pub type Identity = [u8; 24];

fn handle(file: &File) -> HANDLE { HANDLE(file.as_raw_handle()) }

pub(super) fn identity(file: &File) -> io::Result<Identity> {
    let mut info = FILE_ID_INFO::default();
    // SAFETY: 句柄存活，缓冲区与信息类型匹配。
    unsafe { GetFileInformationByHandleEx(handle(file), FileIdInfo, (&mut info as *mut FILE_ID_INFO).cast(), size_of::<FILE_ID_INFO>() as u32) }?;
    let mut bytes = [0; 24];
    bytes[..8].copy_from_slice(&info.VolumeSerialNumber.to_le_bytes());
    bytes[8..].copy_from_slice(&info.FileId.Identifier);
    Ok(bytes)
}

pub(super) fn open_entry(path: &Path, access: u32) -> io::Result<File> {
    OpenOptions::new().access_mode(access).share_mode(SHARE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(path)
}

fn checked_dir(file: &File) -> io::Result<()> {
    if file.metadata()?.file_attributes() & (DIRECTORY | REPARSE) != DIRECTORY {
        return Err(io::Error::other("目录不是普通 Windows 目录"));
    }
    Ok(())
}

fn extended(path: &Path) -> io::Result<PathBuf> {
    // 在改写扩展前缀前拒绝点段和设备命名空间，避免规范化穿过重解析点。
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else { return Err(io::Error::other("需要绝对盘符路径")); };
    let drive = match prefix.kind() {
        Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => drive,
        _ => return Err(io::Error::other("只支持本机盘符路径")),
    };
    if components.next() != Some(Component::RootDir) {
        return Err(io::Error::other("需要绝对盘符路径"));
    }
    let mut result = PathBuf::from(format!(r"\\?\{}:\", drive as char));
    for part in components {
        let Component::Normal(name) = part else { return Err(io::Error::other("路径含点段")); };
        validate_name(name.to_str().ok_or_else(|| io::Error::other("路径必须可表示为 UTF-8"))?)?;
        result.push(name);
    }
    Ok(result)
}

/// 去掉 Windows 扩展前缀：句柄用扩展路径，库里与卡面只存普通盘符路径。
pub fn display_path(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => path.to_path_buf(),
    }
}

fn validate_name(name: &str) -> io::Result<()> {
    validate_relative(name)?;
    if name.contains('/') { return Err(io::Error::other("需要单段文件名")); }
    Ok(())
}

/// 所有祖先句柄以不共享删除方式保持打开，固定逐段打开与后续操作的命名边界。
pub struct Directory {
    path: PathBuf,
    pins: Vec<File>,
}

pub struct PublishedItem {
    pub name: String,
    pub identity: Identity,
}

impl Directory {
    pub fn open(path: &Path) -> io::Result<Self> {
        let full = extended(path)?;
        let mut path = PathBuf::new();
        let mut pins = Vec::new();
        for part in full.components() {
            path.push(part.as_os_str());
            if !matches!(part, Component::Prefix(_)) {
                let file = if let (Some(parent), Component::Normal(name)) = (pins.last(), part) {
                    native::child(parent, name, FILE_GENERIC_READ.0, None)?
                } else {
                    open_entry(&path, FILE_GENERIC_READ.0)?
                };
                checked_dir(&file)?;
                pins.push(file);
            }
        }
        Ok(Self { path, pins })
    }

    pub fn path(&self) -> &Path { &self.path }

    pub fn try_clone(&self) -> io::Result<Self> {
        let pins = self.pins.iter().map(File::try_clone).collect::<io::Result<Vec<_>>>()?;
        Ok(Self { path: self.path.clone(), pins })
    }

    pub fn identity(&self) -> io::Result<Identity> {
        identity(self.pins.last().expect("绝对盘符路径含根句柄"))
    }

    fn file(&self) -> &File { self.pins.last().expect("目录句柄") }

    pub fn create_directory(&self, name: &str) -> io::Result<Self> {
        self.directory(name, Some(true))
    }

    pub fn open_directory(&self, name: &str) -> io::Result<Self> {
        self.directory(name, None)
    }

    fn directory(&self, name: &str, create: Option<bool>) -> io::Result<Self> {
        validate_name(name)?;
        let file = native::child(self.file(), OsStr::new(name), FILE_GENERIC_READ.0, create)?;
        checked_dir(&file)?;
        let mut pins = self.pins.iter().map(File::try_clone).collect::<io::Result<Vec<_>>>()?;
        pins.push(file);
        Ok(Self { path:self.path.join(name), pins })
    }

    pub fn create_file(&self, name: &str) -> io::Result<File> {
        validate_name(name)?;
        native::child(self.file(), OsStr::new(name), FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0, Some(false))
    }

    pub fn file_identity(&self, name: &str) -> io::Result<Identity> {
        identity(&self.read_entry(name)?)
    }

    pub fn open_file(&self, name: &str, write: bool) -> io::Result<File> {
        validate_name(name)?;
        let access = FILE_GENERIC_READ.0 | if write { FILE_GENERIC_WRITE.0 } else { 0 };
        let file = native::child(self.file(), OsStr::new(name), access, None)?;
        let meta = file.metadata()?;
        if !meta.is_file() || meta.file_attributes() & REPARSE != 0 {
            return Err(io::Error::other("需要普通文件"));
        }
        Ok(file)
    }

    pub(super) fn read_entry(&self, name: &str) -> io::Result<File> {
        validate_name(name)?;
        native::child(self.file(), OsStr::new(name), FILE_GENERIC_READ.0, None)
    }

    /// 预留回调必须先持久化顶层名与源身份。冲突后递增重记，移动禁止替换。
    pub fn publish(&self, staging: &Directory, source: &str,
        mut reserve: impl FnMut(&PublishedItem) -> io::Result<()>) -> io::Result<PublishedItem> {
        validate_name(source)?;
        let file = native::child(staging.file(), OsStr::new(source), DELETE.0 | FILE_READ_ATTRIBUTES.0, None)?;
        let attrs = file.metadata()?.file_attributes();
        if attrs & REPARSE != 0 { return Err(io::Error::other("暂存项是重解析点")); }
        let id = identity(&file)?;
        if id[..8] != self.identity()?[..8] { return Err(io::Error::other("发布仅支持同卷移动")); }
        for n in 0..=u32::MAX {
            let name = candidate(source, attrs & DIRECTORY != 0, n);
            validate_name(&name)?;
            match native::child(self.file(), OsStr::new(&name), FILE_READ_ATTRIBUTES.0, None) {
                Ok(_) => continue,
                Err(err) if err.kind() == io::ErrorKind::NotFound => (),
                Err(err) => return Err(err),
            }
            let item = PublishedItem {name, identity:id};
            reserve(&item)?;
            match native::rename(&file, self.file(), &item.name) {
                Ok(()) => return Ok(item),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }
        Err(io::Error::other("同名序号耗尽"))
    }

    pub fn remove_owned(&self, name: &str, expected: &[u8]) -> io::Result<()> {
        validate_name(name)?;
        let file = match open_for_delete(self.file(), OsStr::new(name)) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err),
        };
        if identity(&file)?.as_slice() != expected {
            return Ok(()); // 同名替换项不归任务所有。
        }
        remove_open(&file)
    }
}

fn candidate(name: &str, directory: bool, n: u32) -> String {
    if n == 0 { return name.to_owned(); }
    if !directory && let Some((stem, suffix)) = name.rsplit_once('.') && !stem.is_empty() {
        return format!("{stem} ({n}).{suffix}");
    }
    format!("{name} ({n})")
}

fn open_for_delete(parent: &File, name: &OsStr) -> io::Result<File> {
    native::child(parent, name, FILE_GENERIC_READ.0 | DELETE.0, None)
}

fn remove_open(file: &File) -> io::Result<()> {
    let attrs = file.metadata()?.file_attributes();
    if attrs & (DIRECTORY | REPARSE) == DIRECTORY {
        native::visit_names(file, |name, _| match open_for_delete(file, &name) {
            Ok(child) => remove_open(&child),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err),
        })?;
    }
    let info = FILE_DISPOSITION_INFO_EX { Flags: FILE_DISPOSITION_INFO_EX_FLAGS(
        FILE_DISPOSITION_FLAG_DELETE.0 | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0 | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE.0) };
    // SAFETY: 删除作用于已认领句柄，重解析点只删除链接本身。
    unsafe { SetFileInformationByHandle(handle(file), FileDispositionInfoEx,
        (&info as *const FILE_DISPOSITION_INFO_EX).cast(), size_of::<FILE_DISPOSITION_INFO_EX>() as u32) }?;
    Ok(())
}
