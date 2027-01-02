//! SHA-256 and byte sizes from istupakov/parakeet-tdt-0.6b-{v2,v3}-onnx
//! at onnx-asr-v0.13. Verify each owned buffer before parsing or inference.
use std::{fs::File, io::Read, path::Path};

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn CC_SHA256(data: *const u8, len: u32, digest: *mut u8) -> *mut u8;
}

fn pin(pack: &str, file: &str) -> Option<(u32, &'static str)> {
    let v3 = match pack {
        "onnx-parakeet-v2" => false,
        "onnx-parakeet-v3" => true,
        _ => return None,
    };
    Some(match file {
        "config.json" => (
            97,
            "666903c76b9798caf2c210afd4f6cd60b08a8dbf9800ec8d7a3bc0d2148ac466",
        ),
        "nemo128.onnx" => (
            139764,
            "a9fde1486ebfcc08f328d75ad4610c67835fea58c73ba57e3209a6f6cf019e9f",
        ),
        "encoder-model.int8.onnx" if v3 => (
            652183999,
            "6139d2fa7e1b086097b277c7149725edbab89cc7c7ae64b23c741be4055aff09",
        ),
        "encoder-model.int8.onnx" => (
            652184014,
            "3e0581fda6ab843888b51e56d7ee78b6d5bc3237ec113af1f732d1d5286aa155",
        ),
        "decoder_joint-model.int8.onnx" if v3 => (
            18202004,
            "eea7483ee3d1a30375daedc8ed83e3960c91b098812127a0d99d1c8977667a70",
        ),
        "decoder_joint-model.int8.onnx" => (
            8998286,
            "a449f49acd68979d418651dd2dcb737cc0f1bf0225e009e29ee326354edbf7d3",
        ),
        "vocab.txt" if v3 => (
            93939,
            "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
        ),
        "vocab.txt" => (
            9384,
            "ec182b70dd42113aff6c5372c75cac58c952443eb22322f57bbd7f53977d497d",
        ),
        _ => return None,
    })
}

#[cfg(target_os = "linux")]
pub fn size(pack: &str, file: &str) -> Option<u64> {
    pin(pack, file).map(|(len, _)| len.into())
}

#[cfg(target_os = "macos")]
fn digest(bytes: &[u8]) -> Option<[u8; 32]> {
    let len = u32::try_from(bytes.len()).ok()?;
    let mut digest = [0; 32];
    // CommonCrypto consumes exactly len bytes and writes a 32-byte SHA-256.
    let result = unsafe { CC_SHA256(bytes.as_ptr(), len, digest.as_mut_ptr()) };
    (!result.is_null()).then_some(digest)
}

#[cfg(target_os = "linux")]
fn digest(bytes: &[u8]) -> Option<[u8; 32]> {
    Some(crate::linux::sha256::digest(bytes))
}

fn matches_hash(bytes: &[u8], expected: &str) -> bool {
    digest(bytes).is_some_and(|digest| {
        digest
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
            == expected
    })
}

pub fn read(path: &Path) -> Result<Vec<u8>, String> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let pack = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let (len, hash) = pin(pack, name).ok_or("Unknown model file")?;
    let invalid = || format!("Model missing or invalid: {pack}/{name}");
    if !path.is_file() {
        return Err(invalid());
    }
    let mut file = File::open(path).map_err(|_| invalid())?;
    let info = file.metadata().map_err(|_| invalid())?;
    if !info.is_file() || info.len() != u64::from(len) {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(len as usize)
        .map_err(|_| "Not enough memory for model")?;
    bytes.resize(len as usize, 0);
    file.read_exact(&mut bytes).map_err(|_| invalid())?;
    if !matches_hash(&bytes, hash) {
        return Err(invalid());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_modified_bytes_and_unknown_packs() {
        let (len, hash) = pin("onnx-parakeet-v2", "config.json").unwrap();
        let mut bytes = br#"{
    "model_type": "nemo-conformer-tdt",
    "features_size": 128,
    "subsampling_factor": 8
}"#
        .to_vec();
        assert_eq!(bytes.len(), len as usize);
        assert!(matches_hash(&bytes, hash));
        bytes[0] ^= 1;
        assert!(!matches_hash(&bytes, hash));
        assert!(pin("other", "config.json").is_none());
        for name in crate::ort::ONNX_REQUIRED_FILES {
            for pack in ["onnx-parakeet-v2", "onnx-parakeet-v3"] {
                assert_eq!(pin(pack, name).unwrap().1.len(), 64);
            }
        }
    }
}
