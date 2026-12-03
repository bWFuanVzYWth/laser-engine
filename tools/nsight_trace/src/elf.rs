// SPDX-License-Identifier: GPL-3.0-only
//! 标准 ELF64 section/symtab 解析；redacted RT 仅导出具名范围，不推断缺失代码。
use crate::{
    Result,
    container::{slice, u16_at, u32_at, u64_at},
    sha256,
};
use serde_json::{Value, json};

struct Section {
    name: usize,
    kind: u32,
    address: u64,
    offset: usize,
    size: usize,
    link: usize,
    info: u32,
    stride: usize,
}
fn string(table: &[u8], at: usize) -> Result<String> {
    let tail = table.get(at..).ok_or("ELF string offset out of bounds")?;
    let end = tail
        .iter()
        .position(|&b| b == 0)
        .ok_or("unterminated ELF string")?;
    Ok(String::from_utf8_lossy(&tail[..end]).into_owned())
}
/// 返回函数范围及 text 未修改的反汇编副本；redacted 返回 None 副本。
pub(crate) fn functions(data: &[u8], redacted: bool) -> Result<(Vec<Value>, Option<Vec<u8>>)> {
    if slice(data, 0, 7)? != b"\x7fELF\x02\x01\x01" {
        return Err("expected ELF64 little-endian v1".into());
    }
    let elf_type = u16_at(data, 16)?;
    let machine = u16_at(data, 18)?;
    if machine != 190 || (redacted && elf_type != 2) {
        return Err("unreviewed CUDA ELF type/machine".into());
    }
    let start = usize::try_from(u64_at(data, 40)?)?;
    let stride = usize::from(u16_at(data, 58)?);
    let count = usize::from(u16_at(data, 60)?);
    let names = usize::from(u16_at(data, 62)?);
    if stride != 64 || count == 0 || names >= count {
        return Err("unsupported ELF section table".into());
    }
    slice(data, start, stride * count)?;
    let mut sections = Vec::new();
    for index in 0..count {
        let at = start + index * stride;
        let section = Section {
            name: u32_at(data, at)? as usize,
            kind: u32_at(data, at + 4)?,
            address: u64_at(data, at + 16)?,
            offset: usize::try_from(u64_at(data, at + 24)?)?,
            size: usize::try_from(u64_at(data, at + 32)?)?,
            link: u32_at(data, at + 40)? as usize,
            info: u32_at(data, at + 44)?,
            stride: usize::try_from(u64_at(data, at + 56)?)?,
        };
        if section.kind != 8 {
            slice(data, section.offset, section.size)?;
        }
        sections.push(section);
    }
    let section_names = slice(data, sections[names].offset, sections[names].size)?;
    let mut functions = Vec::new();
    let mut normalized = (!redacted).then(|| data.to_vec());
    for table in sections.iter().filter(|s| s.kind == 2) {
        if table.link >= count
            || table.stride != 24
            || !table.size.is_multiple_of(24)
            || sections[table.link].kind != 3
        {
            return Err("invalid ELF symbol table".into());
        }
        let strings = &sections[table.link];
        let strings = slice(data, strings.offset, strings.size)?;
        for at in (table.offset..table.offset + table.size).step_by(24) {
            let name = u32_at(data, at)? as usize;
            let info = slice(data, at + 4, 1)?[0];
            let section = usize::from(u16_at(data, at + 6)?);
            let value = u64_at(data, at + 8)?;
            let size = u64_at(data, at + 16)?;
            if info & 15 != 2 || section == 0 {
                continue;
            }
            let code = sections
                .get(section)
                .ok_or("ELF function section out of bounds")?;
            let section_name = string(section_names, code.name)?;
            let symbol = string(strings, name)?;
            if redacted {
                if value == 0
                    || size == 0
                    || symbol.is_empty()
                    || code.kind != 8
                    || code.address != 0
                    || code.offset != 0
                    || code.size != 0
                    || !section_name.is_empty()
                {
                    continue;
                }
                value
                    .checked_add(size)
                    .ok_or("redacted ELF range overflow")?;
                functions.push(json!({"symbol":symbol,"gpuVA":value,"bytes":size,"codeAvailable":false,"addressMode":"captureAbsoluteVA/redactedSymbol"}));
                continue;
            }
            if !section_name.starts_with(".text.") {
                continue;
            }
            if size == 0 || size > code.size as u64 {
                return Err("invalid ELF function size".into());
            }
            let end = value.checked_add(size).ok_or("ELF range overflow")?;
            let (relative, va, mode) = if code.address > 0
                && value >= code.address
                && end
                    <= code
                        .address
                        .checked_add(code.size as u64)
                        .ok_or("ELF section address overflow")?
            {
                (value - code.address, Some(value), "absoluteVA")
            } else if end <= code.size as u64 {
                (
                    value,
                    if code.address > 0 {
                        Some(code.address + value)
                    } else {
                        None
                    },
                    "sectionRelative",
                )
            } else if code.address == 0 && value >= code.size as u64 && size == code.size as u64 {
                (0, Some(value), "captureAbsoluteVA/fullTextSection")
            } else {
                return Err("unsupported ELF function address layout".into());
            };
            let code_bytes = slice(data, code.offset, code.size)?;
            functions.push(json!({"symbol":symbol,"section":section_name,"sectionIndex":section,"symbolValueOffset":at+8,
                "sectionOffset":code.offset,"sectionBytes":code.size,"sectionSha256":sha256(code_bytes),"addressMode":mode,
                "relativeOffset":relative,"gpuVA":va,"bytes":size,"registersSectionInfo":code.info>>24,"codeAvailable":true}));
            normalized
                .as_mut()
                .ok_or("missing ELF normalization buffer")?[at + 8..at + 16]
                .copy_from_slice(&relative.to_le_bytes());
        }
    }
    if let Some(copy) = &normalized {
        for f in &functions {
            let at = f["sectionOffset"]
                .as_u64()
                .ok_or("ELF section offset missing")? as usize;
            let size = f["sectionBytes"]
                .as_u64()
                .ok_or("ELF section size missing")? as usize;
            if slice(copy, at, size)? != slice(data, at, size)? {
                return Err("ELF normalization changed text".into());
            }
            if f["addressMode"] == "captureAbsoluteVA/fullTextSection"
                && functions
                    .iter()
                    .filter(|g| f["sectionIndex"] == g["sectionIndex"])
                    .count()
                    != 1
            {
                return Err("ambiguous full-text absolute VA".into());
            }
        }
    }
    Ok((functions, normalized))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_truncated_and_extended_elf_tables() {
        for bytes in [&b""[..], &b"\x7fELF\x02\x01\x01"[..]] {
            assert!(functions(bytes, false).is_err());
        }
        let mut header = vec![0; 64];
        header[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        header[18..20].copy_from_slice(&190u16.to_le_bytes());
        assert!(functions(&header, false).is_err());
    }
}
