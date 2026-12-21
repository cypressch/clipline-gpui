//! 进程工作集整理：只在绳子收起、没有渲染窗需要保活时提示系统回收驻留页。

use windows::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX2,
};
use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};

/// 提示系统把本进程暂时不用的页移出工作集；不修改提交量，下次呼出按需缺页载回。
pub fn trim_working_set() {
    unsafe {
        // (usize::MAX, usize::MAX) 是 Win32 约定的“尽量回收”；失败只影响内存提示，不影响功能。
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

/// 读取当前进程的 `(专用工作集, 私用提交)` 字节数；失败或系统未提供时返回 `(0, 0)`。
pub fn process_memory() -> (u64, u64) {
    let mut counters = PROCESS_MEMORY_COUNTERS_EX2::default();
    let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32;
    counters.cb = size;
    // SAFETY: 结构由本函数持有，cb 为实际大小，句柄是当前进程伪句柄。
    let ok = unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX2).cast::<PROCESS_MEMORY_COUNTERS>(),
            size,
        )
    }
    .is_ok();
    if !ok || counters.PrivateWorkingSetSize == 0 {
        return (0, 0);
    }
    (
        counters.PrivateWorkingSetSize as u64,
        counters.PrivateUsage as u64,
    )
}

#[cfg(test)]
mod tests {
    use super::process_memory;
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::GetCurrentProcess;

    #[test]
    fn reads_private_working_set_within_total_working_set() {
        let (private_working_set, private_usage) = process_memory();
        assert!(private_working_set > 0, "专用工作集应读取成功");
        assert!(private_usage > 0, "私用提交应读取成功");
        let mut counters = PROCESS_MEMORY_COUNTERS::default();
        let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) }.is_ok();
        assert!(ok);
        assert!(private_working_set <= counters.WorkingSetSize as u64, "专用工作集不能超过总工作集");
    }
}
