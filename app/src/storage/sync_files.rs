// 旧版日志中的文件对象只用于识别和跳过旧 LAN 传输。
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FileObject {
    pub sha: [u8; 32],
    pub bytes: u64,
    pub is_dir: bool,
}

impl FileObject {
    pub fn valid(&self) -> bool {
        self.bytes > 12 && super::sync_crypto::fits_object(self.bytes, clip_store::settings::SyncChunkSize::Mb50)
    }
}
