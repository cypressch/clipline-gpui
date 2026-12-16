//! 进程工作集整理：只在绳子收起、没有渲染窗需要保活时提示系统回收驻留页。

use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};

/// 提示系统把本进程暂时不用的页移出工作集；不修改提交量，下次呼出按需缺页载回。
pub fn trim_working_set() {
    unsafe {
        // (usize::MAX, usize::MAX) 是 Win32 约定的“尽量回收”；失败只影响内存提示，不影响功能。
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}
