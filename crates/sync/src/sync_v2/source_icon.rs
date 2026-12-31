//! v2 严格校验 PNG，并且只更改当前卡片的覆盖引用。
use base64::{Engine as _, engine::general_purpose::STANDARD};
use clip_store::db::{
    Db,
    asset::{AssetKind, NewAsset},
    journal::MAX_ICON_BYTES,
};
use image::ImageDecoder as _;
use rusqlite::{Error, Result, Transaction};
use std::path::Path;

pub(super) fn decode(value: &str) -> Result<Vec<u8>> {
    if value.len() > MAX_ICON_BYTES.div_ceil(3) * 4 {
        return Err(Error::InvalidQuery);
    }
    let bytes = STANDARD.decode(value).map_err(|_| Error::InvalidQuery)?;
    if bytes.len() > MAX_ICON_BYTES {
        return Err(Error::InvalidQuery);
    }
    let png = image::codecs::png::PngDecoder::new(std::io::Cursor::new(&bytes))
        .map_err(|_| Error::InvalidQuery)?;
    let (width, height) = png.dimensions();
    if !(1..=512).contains(&width) || !(1..=512).contains(&height) {
        return Err(Error::InvalidQuery);
    }
    let size = png.total_bytes() as usize;
    png.read_image(&mut vec![0; size])
        .map_err(|_| Error::InvalidQuery)?;
    Ok(bytes)
}

pub(crate) fn apply(
    tx: &Transaction<'_>,
    root: &Path,
    uid: &str,
    icon: Option<&str>,
) -> Result<()> {
    let asset = icon
        .map(|icon| {
            let bytes = decode(icon)?;
            Db::store_asset_at(
                tx,
                root,
                NewAsset {
                    kind: AssetKind::Icon,
                    bucket: "data/icons",
                    bytes: &bytes,
                    width: 0,
                    height: 0,
                    ext: "png",
                    codec: "kept",
                    orig_bytes: 0,
                    orig_ext: "",
                    tier: "",
                },
            )
            .ok_or(Error::InvalidQuery)
        })
        .transpose()?;
    clip_store::db::source_icon::set_received(tx, uid, asset.as_ref().map(|a| a.uid.as_str()))
}
