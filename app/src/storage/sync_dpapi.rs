//! Windows 当前用户绑定的同步凭据加解密。

use std::io;
use windows::{
    Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    },
    core::PCWSTR,
};
use zeroize::{Zeroize, Zeroizing};

const MAX_SECRET: usize = 16 * 1024;
const MAX_PROTECTED: usize = 64 * 1024;

struct Blob(CRYPT_INTEGER_BLOB);
impl Drop for Blob {
    fn drop(&mut self) {
        if !self.0.pbData.is_null() {
            unsafe {
                std::slice::from_raw_parts_mut(self.0.pbData, self.0.cbData as usize).zeroize();
                let _ = LocalFree(Some(HLOCAL(self.0.pbData.cast())));
            }
        }
    }
}

pub(super) fn transform(input: &[u8], protect: bool) -> io::Result<Zeroizing<Vec<u8>>> {
    let max = if protect { MAX_SECRET } else { MAX_PROTECTED };
    if input.is_empty() || input.len() > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid sync secret size",
        ));
    }
    let input = CRYPT_INTEGER_BLOB {
        cbData: input.len() as u32,
        pbData: input.as_ptr().cast_mut(),
    };
    let mut output = Blob(CRYPT_INTEGER_BLOB::default());
    unsafe {
        if protect {
            CryptProtectData(
                &input,
                PCWSTR::null(),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output.0,
            )
        } else {
            CryptUnprotectData(
                &input,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output.0,
            )
        }
        .map_err(io::Error::other)?;
        let size = output.0.cbData as usize;
        let max = if protect { MAX_PROTECTED } else { MAX_SECRET };
        if output.0.pbData.is_null() || !(1..=max).contains(&size) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid DPAPI output size",
            ));
        }
        Ok(Zeroizing::new(
            std::slice::from_raw_parts(output.0.pbData, size).to_vec(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_round_trip_and_corruption() {
        let data = b"synthetic credential fixture";
        let mut wire = transform(data, true).unwrap();
        assert!(!wire.windows(data.len()).any(|window| window == data));
        assert_eq!(&*transform(&wire, false).unwrap(), data);
        let half = wire.len() / 2;
        wire.truncate(half);
        assert!(transform(&wire, false).is_err());
    }
}
