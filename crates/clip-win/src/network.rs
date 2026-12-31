//! 从 Windows 的 IPv4 接口表读取局域网广播目标。
use std::{collections::BTreeSet, mem, net::Ipv4Addr, slice};
use windows::Win32::{
    Foundation::ERROR_INSUFFICIENT_BUFFER,
    NetworkManagement::IpHelper::{GetIpAddrTable, MIB_IPADDRROW_XP, MIB_IPADDRTABLE},
};

pub fn lan_broadcasts() -> BTreeSet<Ipv4Addr> {
    let mut bytes = 0;
    // 第一次调用只读取系统要求的缓冲区大小。
    if unsafe { GetIpAddrTable(None, &mut bytes, false) } != ERROR_INSUFFICIENT_BUFFER.0 {
        return BTreeSet::new();
    }
    // 字缓冲区满足表头及行的对齐要求。接口热插拔使缓冲区失效时，下轮重新读取。
    let mut table = vec![0u32; (bytes as usize).div_ceil(mem::size_of::<u32>())];
    let raw = table.as_mut_ptr().cast::<MIB_IPADDRTABLE>();
    if table.is_empty() || unsafe { GetIpAddrTable(Some(raw), &mut bytes, false) } != 0 {
        return BTreeSet::new();
    }
    let offset = mem::offset_of!(MIB_IPADDRTABLE, table);
    let bytes = (bytes as usize).min(mem::size_of_val(table.as_slice()));
    if bytes < offset {
        return BTreeSet::new();
    }
    // 第一项数量及后续行由 Win32 填写，按已分配长度限制行数。
    let count = table[0] as usize;
    let rows = unsafe {
        let first = raw.cast::<u8>().add(offset).cast::<MIB_IPADDRROW_XP>();
        let available = (bytes - offset) / mem::size_of::<MIB_IPADDRROW_XP>();
        slice::from_raw_parts(first, count.min(available))
    };
    rows.iter()
        .filter_map(|row| {
            directed_broadcast(
                Ipv4Addr::from(row.dwAddr.to_ne_bytes()),
                Ipv4Addr::from(row.dwMask.to_ne_bytes()),
            )
        })
        .collect()
}

fn directed_broadcast(ip: Ipv4Addr, mask: Ipv4Addr) -> Option<Ipv4Addr> {
    let mask = u32::from(mask);
    let host = !mask;
    (ip.is_private() || ip.is_link_local()).then_some(())?;
    if mask == 0 || host < 3 || host & host.wrapping_add(1) != 0 {
        return None;
    }
    Some(Ipv4Addr::from(u32::from(ip) | host))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_lan_subnets_with_an_ipv4_broadcast_are_used() {
        let broadcast =
            |ip: &str, mask: &str| directed_broadcast(ip.parse().unwrap(), mask.parse().unwrap());
        assert_eq!(
            broadcast("192.168.31.233", "255.255.255.0"),
            Some(Ipv4Addr::new(192, 168, 31, 255))
        );
        assert_eq!(
            broadcast("10.0.1.23", "255.255.254.0"),
            Some(Ipv4Addr::new(10, 0, 1, 255))
        );
        assert_eq!(broadcast("198.18.0.1", "255.255.255.252"), None);
        assert_eq!(broadcast("192.168.31.233", "255.255.255.254"), None);
        assert_eq!(broadcast("127.0.0.1", "255.0.0.0"), None);
    }
}
