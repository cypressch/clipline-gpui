//! S4b：系统级文件拖出。
//!
//! GPUI 的 Windows 后端没有实现 `start_external_drag`（`can_start_external_drag` 默认 false），
//! 所以拖拽幽灵只在窗口内绘制，进入资源管理器就消失、且会被资源管理器盖住。
//! 这里改用系统 OLE 拖拽：以 Shell 的 IDataObject（CF_HDROP）为数据源，自实现 IDropSource，
//! 在 UI 线程跑 DoDragDrop。拖拽图像由系统绘制，进入资源管理器后不会消失。

use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Once;

use raw_window_handle::HasWindowHandle;
use windows::core::{implement, BOOL, PCWSTR};
use windows::Win32::Foundation::{
    DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, S_OK,
};
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::Ole::{
    DoDragDrop, IDropSource, IDropSource_Impl, OleInitialize, DROPEFFECT, DROPEFFECT_COPY,
};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    BHID_DataObject, ILFree, ILCreateFromPathW, SHCreateShellItemArrayFromIDLists,
};

/// 是否正处在 OLE 拖拽的模态循环里。
/// 模态循环期间不能再走 GPUI 的实体更新（会与已借出的状态互锁），其它定时任务需要先查这个标志。
static DRAG_ACTIVE: AtomicBool = AtomicBool::new(false);

/// 供界面定时任务判断当前是否在拖拽中。
pub fn is_dragging() -> bool {
    DRAG_ACTIVE.load(Ordering::Relaxed)
}

/// 保证 OLE 只初始化一次；UI 线程必须是 STA，重复调用无害。
fn init_ole() {
    static INIT: Once = Once::new();
    INIT.call_once(|| unsafe {
        // 已初始化时会返回错误（模式不同或已初始化），忽略即可。
        let _ = OleInitialize(None);
    });
}

/// 把若干本地路径包装成资源管理器认识的 Shell 数据对象（等价于资源管理器自己拖文件时的对象）。
fn shell_file_object(paths: &[PathBuf]) -> Result<IDataObject, String> {
    // 路径先转成以 NUL 结尾的 UTF-16，再逐个转成 PIDL。
    let wide_paths: Vec<Vec<u16>> = paths
        .iter()
        .map(|path| path.as_os_str().encode_wide().chain(std::iter::once(0)).collect())
        .collect();
    unsafe {
        let pidls: Vec<*mut ITEMIDLIST> = wide_paths
            .iter()
            .map(|wide| ILCreateFromPathW(PCWSTR(wide.as_ptr())))
            .filter(|pidl| !pidl.is_null())
            .collect();
        if pidls.is_empty() {
            return Err("没有可拖出的有效路径".to_string());
        }
        // Shell 需要的是 PIDL 指针数组。
        let list: Vec<*const ITEMIDLIST> = pidls.iter().map(|pidl| *pidl as *const _).collect();
        let object = SHCreateShellItemArrayFromIDLists(&list)
            .and_then(|array| array.BindToHandler::<_, IDataObject>(None, &BHID_DataObject));
        // PIDL 由调用方负责释放。
        for pidl in &pidls {
            ILFree(Some(*pidl as *const _));
        }
        object.map_err(|err| format!("创建拖拽数据对象失败：{err}"))
    }
}

/// 拖拽源：按 Esc 取消、松开左键放下，其余时间交给系统画默认拖拽图像。
#[implement(IDropSource)]
struct FileDropSource;

impl IDropSource_Impl for FileDropSource_Impl {
    /// 决定这次拖拽是继续、取消还是放下。
    fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> windows::core::HRESULT {
        if escape.as_bool() {
            DRAGDROP_S_CANCEL
        } else if (keys & MK_LBUTTON) == MODIFIERKEYS_FLAGS(0) {
            DRAGDROP_S_DROP
        } else {
            S_OK
        }
    }

    /// 让系统使用默认拖拽光标与拖拽图像（资源管理器会自己显示文件缩略图）。
    fn GiveFeedback(&self, _effect: DROPEFFECT) -> windows::core::HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/// 在给定窗口上发起一次系统文件拖拽；返回是否成功放下。
/// 必须在 UI 线程调用：DoDragDrop 会进入系统模态拖拽循环，直到用户松手或取消。
pub fn begin_file_drag(window: &(impl HasWindowHandle + ?Sized), paths: &[PathBuf]) -> Result<bool, String> {
    init_ole();
    // 只是确认窗口确实是 Win32 句柄、且当前在 UI 线程上。
    let _ = crate::win_frame::hwnd_of(window)?;
    let data = shell_file_object(paths)?;
    let source: IDropSource = FileDropSource.into();
    let mut effect = DROPEFFECT::default();
    // 只提供「复制」：避免目标以「移动」接受后把源文件取走（发现 8）。
    // 拖拽图像由独立的置顶分层窗口全程跟随光标。
    // 拖拽图像上显示第一个文件名，跟真实拖拽一致。
    let label = paths
        .first()
        .and_then(|path| path.file_name())
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "文件".to_string());
    let ghost = crate::ghost::Ghost::spawn(&label);
    // 进入模态循环前置位，避免 300ms 定时刷新在循环内部更新实体导致互锁。
    DRAG_ACTIVE.store(true, Ordering::Relaxed);
    let hr = unsafe { DoDragDrop(&data, &source, DROPEFFECT_COPY, &mut effect) };
    DRAG_ACTIVE.store(false, Ordering::Relaxed);
    ghost.stop();
    Ok(hr == DRAGDROP_S_DROP)
}