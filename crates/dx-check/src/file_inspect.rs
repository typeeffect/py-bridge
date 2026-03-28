//! File header inspection for tensor shape inference.
//!
//! Reads `.npy` and `.safetensors` file headers to extract tensor shapes
//! at type-check time, without loading full data into memory.

use std::fs::File;
use std::io::{Read, BufReader};

/// Result of inspecting a tensor file.
#[derive(Debug, Clone)]
pub struct TensorFileInfo {
    /// Shape dimensions, e.g. [60000, 784]
    pub shape: Vec<u64>,
    /// Data type string, e.g. "float64", "float32"
    pub dtype: String,
}

/// Inspect a file and return its tensor shape and dtype, if detectable.
pub fn inspect_file(path: &str) -> Option<TensorFileInfo> {
    if path.ends_with(".npy") {
        inspect_npy(path)
    } else if path.ends_with(".safetensors") {
        inspect_safetensors(path)
    } else {
        None
    }
}

/// Read .npy file header (NumPy format).
///
/// Format:
/// - Magic: `\x93NUMPY` (6 bytes)
/// - Version: major (1 byte), minor (1 byte)
/// - Header length: 2 bytes (v1) or 4 bytes (v2), little-endian
/// - Header: Python dict as ASCII, e.g. `{'descr': '<f8', 'fortran_order': False, 'shape': (60000, 784), }`
fn inspect_npy(path: &str) -> Option<TensorFileInfo> {
    let file = File::open(path).ok()?;
    let mut reader = BufReader::new(file);

    // Read magic number: \x93NUMPY
    let mut magic = [0u8; 6];
    reader.read_exact(&mut magic).ok()?;
    if magic[0] != 0x93 || &magic[1..6] != b"NUMPY" {
        return None;
    }

    // Read version
    let mut version = [0u8; 2];
    reader.read_exact(&mut version).ok()?;
    let major = version[0];

    // Read header length
    let header_len = if major <= 1 {
        let mut len_bytes = [0u8; 2];
        reader.read_exact(&mut len_bytes).ok()?;
        u16::from_le_bytes(len_bytes) as usize
    } else {
        let mut len_bytes = [0u8; 4];
        reader.read_exact(&mut len_bytes).ok()?;
        u32::from_le_bytes(len_bytes) as usize
    };

    // Read header string
    let mut header_buf = vec![0u8; header_len];
    reader.read_exact(&mut header_buf).ok()?;
    let header = String::from_utf8_lossy(&header_buf);

    // Parse shape from header dict: 'shape': (60000, 784)
    let shape = parse_npy_shape(&header)?;

    // Parse dtype from header dict: 'descr': '<f8'
    let dtype = parse_npy_dtype(&header).unwrap_or_else(|| "unknown".to_string());

    Some(TensorFileInfo { shape, dtype })
}

/// Parse shape tuple from npy header string.
///
/// Looks for `'shape': (d1, d2, ...)` in the Python dict string.
fn parse_npy_shape(header: &str) -> Option<Vec<u64>> {
    // Find 'shape':
    let shape_key = "'shape':";
    let idx = header.find(shape_key)?;
    let after = &header[idx + shape_key.len()..];

    // Find the opening paren
    let open = after.find('(')?;
    let close = after.find(')')?;
    if close <= open {
        return None;
    }

    let inner = after[open + 1..close].trim();
    if inner.is_empty() {
        // Scalar: shape ()
        return Some(vec![]);
    }

    let dims: Option<Vec<u64>> = inner
        .split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<u64>().ok())
        .collect();

    dims
}

/// Parse dtype descriptor from npy header.
///
/// Looks for `'descr': '<f8'` and converts to a human-readable name.
fn parse_npy_dtype(header: &str) -> Option<String> {
    let key = "'descr':";
    let idx = header.find(key)?;
    let after = &header[idx + key.len()..];

    // Find quoted string
    let q1 = after.find('\'')?;
    let rest = &after[q1 + 1..];
    let q2 = rest.find('\'')?;
    let descr = &rest[..q2];

    Some(npy_descr_to_name(descr).to_string())
}

/// Convert numpy dtype descriptor to human-readable name.
fn npy_descr_to_name(descr: &str) -> &str {
    // Strip byte order prefix (<, >, =, |)
    let d = descr.trim_start_matches(|c| c == '<' || c == '>' || c == '=' || c == '|');
    match d {
        "f8" => "float64",
        "f4" => "float32",
        "f2" => "float16",
        "i8" => "int64",
        "i4" => "int32",
        "i2" => "int16",
        "i1" => "int8",
        "u8" => "uint64",
        "u4" => "uint32",
        "u2" => "uint16",
        "u1" => "uint8",
        "b1" => "bool",
        _ => descr,
    }
}

/// Read .safetensors header (JSON at start of file).
///
/// Format:
/// - First 8 bytes: u64 little-endian = length of JSON header
/// - Next `length` bytes: JSON object mapping tensor names to metadata
///   Each entry has `"dtype"`, `"shape"`, `"data_offsets"` fields.
///
/// Returns the shape of the first tensor found.
fn inspect_safetensors(path: &str) -> Option<TensorFileInfo> {
    let file = File::open(path).ok()?;
    let mut reader = BufReader::new(file);

    // Read header length (8 bytes, u64 LE)
    let mut len_bytes = [0u8; 8];
    reader.read_exact(&mut len_bytes).ok()?;
    let header_len = u64::from_le_bytes(len_bytes) as usize;

    // Sanity check: header shouldn't be too large
    if header_len > 100_000_000 {
        return None;
    }

    // Read JSON header
    let mut header_buf = vec![0u8; header_len];
    reader.read_exact(&mut header_buf).ok()?;
    let header = String::from_utf8(header_buf).ok()?;

    // Simple JSON parsing: find first "shape": [d1, d2, ...]
    parse_safetensors_first_shape(&header)
}

/// Parse the first tensor shape from a safetensors JSON header.
///
/// We do minimal JSON parsing to avoid a serde dependency:
/// find `"shape":[...]` and extract the numbers.
fn parse_safetensors_first_shape(json: &str) -> Option<TensorFileInfo> {
    // Find first "shape" key
    let shape_key = "\"shape\"";
    let idx = json.find(shape_key)?;
    let after = &json[idx + shape_key.len()..];

    // Skip whitespace and colon
    let after = after.trim_start();
    let after = after.strip_prefix(':')?;
    let after = after.trim_start();

    // Find [...]
    let open = after.find('[')?;
    let close = after.find(']')?;
    if close <= open {
        return None;
    }

    let inner = after[open + 1..close].trim();
    let shape: Option<Vec<u64>> = if inner.is_empty() {
        Some(vec![])
    } else {
        inner
            .split(',')
            .map(|s| s.trim().parse::<u64>().ok())
            .collect()
    };

    // Find dtype
    let dtype = parse_safetensors_dtype(json).unwrap_or_else(|| "unknown".to_string());

    Some(TensorFileInfo {
        shape: shape?,
        dtype,
    })
}

/// Parse dtype from safetensors JSON header.
fn parse_safetensors_dtype(json: &str) -> Option<String> {
    let key = "\"dtype\"";
    let idx = json.find(key)?;
    let after = &json[idx + key.len()..];
    let after = after.trim_start();
    let after = after.strip_prefix(':')?;
    let after = after.trim_start();
    let after = after.strip_prefix('"')?;
    let end = after.find('"')?;
    Some(after[..end].to_lowercase())
}

/// Format a shape as a type string, e.g. `Tensor[60000, 784]`.
pub fn format_tensor_type(info: &TensorFileInfo) -> String {
    let dims: Vec<String> = info.shape.iter().map(|d| d.to_string()).collect();
    format!("Tensor[{}] ({})", dims.join(", "), info.dtype)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_npy_shape() {
        let header = "{'descr': '<f8', 'fortran_order': False, 'shape': (60000, 784), }";
        let shape = parse_npy_shape(header).unwrap();
        assert_eq!(shape, vec![60000, 784]);
    }

    #[test]
    fn test_parse_npy_shape_1d() {
        let header = "{'descr': '<f4', 'fortran_order': False, 'shape': (100,), }";
        let shape = parse_npy_shape(header).unwrap();
        assert_eq!(shape, vec![100]);
    }

    #[test]
    fn test_parse_npy_shape_scalar() {
        let header = "{'descr': '<f8', 'fortran_order': False, 'shape': (), }";
        let shape = parse_npy_shape(header).unwrap();
        assert_eq!(shape, vec![]);
    }

    #[test]
    fn test_parse_npy_dtype() {
        let header = "{'descr': '<f8', 'fortran_order': False, 'shape': (10,), }";
        let dtype = parse_npy_dtype(header).unwrap();
        assert_eq!(dtype, "float64");
    }

    #[test]
    fn test_parse_npy_dtype_float32() {
        let header = "{'descr': '<f4', 'fortran_order': False, 'shape': (10,), }";
        let dtype = parse_npy_dtype(header).unwrap();
        assert_eq!(dtype, "float32");
    }

    #[test]
    fn test_parse_safetensors_shape() {
        let json = r#"{"weight": {"dtype": "F32", "shape": [768, 3072], "data_offsets": [0, 9437184]}}"#;
        let info = parse_safetensors_first_shape(json).unwrap();
        assert_eq!(info.shape, vec![768, 3072]);
        assert_eq!(info.dtype, "f32");
    }

    #[test]
    fn test_format_tensor_type() {
        let info = TensorFileInfo {
            shape: vec![60000, 784],
            dtype: "float64".to_string(),
        };
        assert_eq!(format_tensor_type(&info), "Tensor[60000, 784] (float64)");
    }

    #[test]
    fn test_inspect_nonexistent_file() {
        assert!(inspect_file("/nonexistent/file.npy").is_none());
    }
}
