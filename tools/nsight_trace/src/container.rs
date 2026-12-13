// SPDX-License-Identifier: GPL-3.0-only
//! 从 simple_engine 的 format.py 移植；严格接受已审查的 WRPV v10/v11 分块布局。
use crate::{Result, sha256};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// 一个已校验并解压的 chunk；数据所有权属于本次分析。
pub struct Chunk {
    /// 文件中的稳定 chunk 编号；0 为 protobuf，1 为 counter image。
    pub id: u64,
    /// 原容器偏移、块大小与解压数据 hash。
    pub evidence: Value,
    /// 无大小前缀的解压结果。
    pub bytes: Vec<u8>,
}

pub(crate) fn slice(bytes: &[u8], at: usize, len: usize) -> Result<&[u8]> {
    bytes
        .get(at..at.checked_add(len).ok_or("offset overflow")?)
        .ok_or_else(|| format!("truncated data at {at}, size {len}").into())
}
pub(crate) fn u64_at(bytes: &[u8], at: usize) -> Result<u64> {
    Ok(u64::from_le_bytes(slice(bytes, at, 8)?.try_into()?))
}
pub(crate) fn u32_at(bytes: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(slice(bytes, at, 4)?.try_into()?))
}
pub(crate) fn u16_at(bytes: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(slice(bytes, at, 2)?.try_into()?))
}

/// v10 与 v11 共用分块布局，protobuf 描述符须另外按版本校验。
pub fn version(bytes: &[u8]) -> Result<u32> {
    let ver = u32_at(bytes, 4)?;
    if slice(bytes, 0, 4)? != b"WRPV" || !matches!(ver, 10 | 11) {
        return Err("unsupported container; expected WRPV v10/v11".into());
    }
    Ok(ver)
}

/// 检查所有边界、chunk 唯一性、压缩标记和容量上限后解压；未知版本或 flags 返回错误。
pub fn unpack(bytes: &[u8], max_chunk: usize, max_total: usize) -> Result<Vec<Chunk>> {
    version(bytes)?;
    let mut cursor = 8;
    let mut total = 0usize;
    let mut ids = BTreeSet::new();
    let mut chunks = Vec::new();
    while cursor < bytes.len() {
        let offset = cursor;
        let marker = u64_at(bytes, cursor)?;
        let count = u64_at(bytes, cursor + 8)?;
        let size = usize::try_from(u64_at(bytes, cursor + 16)?)?;
        let id = marker >> 32;
        // 大型捕获实际含 21 个块。块数只受输入中容得下的 24B 块头约束，
        // 解压内存仍由 chunk / total 上限和逐块剩余空间约束。
        let remaining_headers = bytes.len().saturating_sub(cursor + 24) / 24;
        if !matches!(marker & 0xffff_ffff, 0x1234 | 0x11234)
            || count == 0
            || count > remaining_headers as u64
        {
            return Err("unsupported chunk marker or block count".into());
        }
        if !ids.insert(id) {
            return Err("duplicate chunk id".into());
        }
        total = total.checked_add(size).ok_or("total size overflow")?;
        if size > max_chunk || total > max_total {
            return Err("decompression size limit exceeded".into());
        }
        cursor += 24;
        let mut data = Vec::new();
        data.try_reserve_exact(size)?;
        let mut blocks = Vec::new();
        for _ in 0..count {
            let block_marker = u64_at(bytes, cursor)?;
            let compressed = usize::try_from(u64_at(bytes, cursor + 8)?)?;
            let uncompressed = usize::try_from(u64_at(bytes, cursor + 16)?)?;
            if block_marker != 0x14321 || uncompressed > size.saturating_sub(data.len()) {
                return Err("invalid LZ4 block marker or size".into());
            }
            let encoded = slice(bytes, cursor + 24, compressed)?;
            let begin = data.len();
            data.resize(begin + uncompressed, 0);
            let written = lz4_flex::block::decompress_into(encoded, &mut data[begin..])?;
            if written != uncompressed {
                return Err("LZ4 output size mismatch".into());
            }
            blocks.push(json!({"offset":cursor,"compressedBytes":compressed,"uncompressedBytes":uncompressed}));
            cursor = cursor
                .checked_add(24)
                .and_then(|c| c.checked_add(compressed))
                .ok_or("offset overflow")?;
        }
        if data.len() != size {
            return Err("chunk output size mismatch".into());
        }
        chunks.push(Chunk {id, evidence:json!({"id":id,"offset":offset,"marker":format!("0x{marker:x}"),
            "privateFlags":(marker>>16)&65535,"uncompressedBytes":size,"sha256":sha256(&data),"blocks":blocks,
            "path":format!("chunks/chunk-{id}.bin")}), bytes:data});
    }
    if chunks.is_empty() {
        return Err("empty WRPV container".into());
    }
    Ok(chunks)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn capture(id: u64) -> Vec<u8> {
        let mut bytes = b"WRPV\x0a\0\0\0".to_vec();
        for n in [(id << 32) | 0x1234, 1, 1, 0x14321, 2, 1] {
            bytes.extend(n.to_le_bytes());
        }
        bytes.extend([0x10, 42]);
        bytes
    }
    #[test]
    fn version_selects_schema_without_relaxing_block_checks() {
        for ver in [9u8, 10, 11, 12] {
            let mut data = capture(0);
            data[4] = ver;
            assert_eq!(unpack(&data, 10, 10).is_ok(), matches!(ver, 10 | 11));
            data.pop();
            assert!(unpack(&data, 10, 10).is_err());
        }
    }
    #[test]
    fn literal_block_roundtrips_and_truncation_fails() {
        let data = capture(0);
        assert_eq!(unpack(&data, 10, 10).unwrap()[0].bytes, [42]);
        for n in 0..data.len() {
            assert!(unpack(&data[..n], 10, 10).is_err(), "length {n}");
        }
    }
    #[test]
    fn large_capture_with_twenty_one_blocks_preserves_order_and_total() {
        let mut data = b"WRPV\x0a\0\0\0".to_vec();
        for n in [0x11234u64, 21, 21] {
            data.extend(n.to_le_bytes());
        }
        for i in 0..21u8 {
            for n in [0x14321u64, 2, 1] {
                data.extend(n.to_le_bytes());
            }
            data.extend([0x10, i]);
        }
        assert_eq!(
            unpack(&data, 21, 21).unwrap()[0].bytes,
            (0..21).collect::<Vec<u8>>()
        );
        assert!(unpack(&data, 20, 21).is_err());
        assert!(unpack(&data[..data.len() - 1], 21, 21).is_err());
        data[16..24].copy_from_slice(&1000u64.to_le_bytes());
        assert!(unpack(&data, 21, 21).is_err());
    }
    #[test]
    fn rejects_duplicates_unknown_flags_and_capacity_before_decompression() {
        let mut data = capture(0);
        data.extend_from_slice(&capture(0)[8..]);
        assert!(unpack(&data, 10, 10).is_err());
        let mut data = capture(0);
        data[10] = 2;
        assert!(unpack(&data, 10, 10).is_err());
        assert!(unpack(&capture(0), 0, 10).is_err());
        assert!(unpack(&capture(0), 10, 0).is_err());
    }
}
