use std::{ffi::{OsStr, OsString}, fs::File, io, os::windows::{ffi::{OsStrExt, OsStringExt}, io::FromRawHandle}};
use windows::{Wdk::{Foundation::OBJECT_ATTRIBUTES, Storage::FileSystem::*}, Win32::{
    Foundation::{HANDLE, NTSTATUS, OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, UNICODE_STRING},
    Storage::FileSystem::*, System::IO::IO_STATUS_BLOCK,
}};
use super::{SHARE, handle};

fn status_result(status: NTSTATUS) -> io::Result<()> {
    if status.0 >= 0 { return Ok(()); }
    // SAFETY: 只转换状态码。
    Err(io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(status) } as i32))
}

pub(super) fn child(parent: &File, name: &OsStr, access: u32, create: Option<bool>) -> io::Result<File> {
    // 入口仅接受一个名称段。保留原始 UTF-16，避免清理时改写合法磁盘名称。
    let wide: Vec<u16> = name.encode_wide().collect();
    if wide.is_empty() || wide.len() > 255 || name == "." || name == ".."
        || wide.iter().any(|&c| [0, 47, 58, 92].contains(&c)) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "需要单段文件名"));
    }
    let length = (wide.len() * 2) as u16;
    let name = UNICODE_STRING {Length:length, MaximumLength:length, Buffer:windows_core::PWSTR(wide.as_ptr().cast_mut())};
    let attrs = OBJECT_ATTRIBUTES {Length:size_of::<OBJECT_ATTRIBUTES>() as u32,RootDirectory:handle(parent),ObjectName:&name,
        Attributes:OBJ_CASE_INSENSITIVE, ..Default::default()};
    let mut result = HANDLE::default();
    let mut status = IO_STATUS_BLOCK::default();
    let options = FILE_SYNCHRONOUS_IO_NONALERT.0 | FILE_OPEN_REPARSE_POINT.0 | match create {
        Some(true) => FILE_DIRECTORY_FILE.0,
        Some(false) => FILE_NON_DIRECTORY_FILE.0,
        None => 0,
    };
    // SAFETY: 所有结构和父句柄在同步调用期间有效，成功时返回独占句柄所有权。
    status_result(unsafe { NtCreateFile(&mut result, FILE_ACCESS_RIGHTS(access | SYNCHRONIZE.0),
        &attrs, &mut status, None, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_MODE(SHARE),
        if create.is_some() {FILE_CREATE} else {FILE_OPEN}, NTCREATEFILE_CREATE_OPTIONS(options), None, 0) })?;
    Ok(unsafe { File::from_raw_handle(result.0) })
}

pub(super) fn rename(file: &File, root: &File, destination: &str) -> io::Result<()> {
    let name: Vec<u16> = destination.encode_utf16().collect();
    let offset = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
    let length = offset + name.len() * 2;
    let mut buffer = vec![FILE_RENAME_INFO::default(); length.div_ceil(size_of::<FILE_RENAME_INFO>())];
    buffer[0].RootDirectory = handle(root);
    buffer[0].FileNameLength = (name.len() * 2) as u32;
    let ptr = buffer.as_mut_ptr().cast::<u8>();
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: 对齐的缓冲区覆盖首部及整个名称，默认标志禁止替换。
    status_result(unsafe {
        std::ptr::copy_nonoverlapping(name.as_ptr(), ptr.add(offset).cast(), name.len());
        NtSetInformationFile(handle(file), &mut status, ptr.cast(), length as u32, FileRenameInformation)
    })
}

pub(in crate::manual_media) fn visit_names(file: &File, mut visit: impl FnMut(OsString, u32) -> io::Result<()>) -> io::Result<()> {
    let mut buf = [0_u64; 2048];
    let mut class = FileFullDirectoryRestartInfo;
    loop {
        // SAFETY: 缓冲区对齐、可写且覆盖声明容量。字段读取均执行边界检查。
        let result = unsafe { GetFileInformationByHandleEx(handle(file), class, buf.as_mut_ptr().cast(), size_of_val(&buf) as u32) };
        match result {
            Ok(()) => (),
            Err(e) if e.code().0 & 0xffff == 18 => return Ok(()),
            Err(e) => return Err(e.into()),
        }
        class = FileFullDirectoryInfo;
        // SAFETY: u64 数组全部初始化，字节视图不超出数组范围。
        let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), size_of_val(&buf)) };
        let malformed = || io::Error::new(io::ErrorKind::InvalidData, "无效目录枚举记录");
        let mut pos = 0;
        loop {
            let entry = bytes.get(pos..).ok_or_else(malformed)?;
            let get = |offset| -> io::Result<u32> {
                let field = entry.get(offset..offset+4).ok_or_else(malformed)?;
                Ok(u32::from_le_bytes(field.try_into().unwrap()))
            };
            let next = get(0)? as usize;
            let length = get(std::mem::offset_of!(FILE_FULL_DIR_INFO, FileNameLength))? as usize;
            let attrs = get(std::mem::offset_of!(FILE_FULL_DIR_INFO, FileAttributes))?;
            let start = std::mem::offset_of!(FILE_FULL_DIR_INFO, FileName);
            let end = start.checked_add(length).ok_or_else(malformed)?;
            if length % 2 != 0 || next != 0 && (next < end || next > entry.len()) { return Err(malformed()); }
            let wide: Vec<_> = entry.get(start..end).ok_or_else(malformed)?.chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0],b[1]])).collect();
            let name = OsString::from_wide(&wide);
            if name != "." && name != ".." { visit(name, attrs)?; }
            if next == 0 { break; }
            pos += next;
        }
    }
}
