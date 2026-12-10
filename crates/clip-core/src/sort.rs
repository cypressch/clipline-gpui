//! 剪贴板卡片的内存排序，顺序与存储层查询一致。

use std::cmp::Reverse;

use crate::model::ClipItem;

/// 置顶优先，置顶按置顶时间升序，同组按卡片时间与 ID 降序。
pub fn item_order(item: &ClipItem) -> (bool, Option<i64>, Reverse<i64>, Reverse<u64>) {
    (
        item.topped_at.is_none(),
        item.topped_at,
        Reverse(item.ts),
        Reverse(item.id),
    )
}

pub fn sort_items(items: &mut [ClipItem]) {
    items.sort_unstable_by_key(item_order);
}
