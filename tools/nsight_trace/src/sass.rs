// SPDX-License-Identifier: GPL-3.0-only
//! nvdisasm 文本索引；重复 symbol/offset 保留所有记录，不能随意选择一个。
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Instruction {
    pub offset: u64,
    pub opcode: String,
    pub mnemonic: String,
    pub instruction: String,
    pub source_file: Option<String>,
    pub source_line: Option<usize>,
    pub sass_line: usize,
}
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Function {
    pub instructions: BTreeMap<u64, Vec<Instruction>>,
    pub opcode_counts: BTreeMap<String, usize>,
    pub ambiguous_offsets: Vec<u64>,
}
pub(crate) type Index = BTreeMap<String, Function>;
pub(crate) fn parse(text: &str) -> Index {
    let mut result = Index::new();
    let mut current = None;
    let (mut file, mut source_line) = (None, None);
    for (line_number, line) in text.lines().enumerate() {
        let line = line.trim();
        if let Some(section) = line
            .strip_prefix(".section")
            .filter(|s| s.starts_with(char::is_whitespace))
            .and_then(|s| s.split([',', ' ', '\t']).find(|s| !s.is_empty()))
        {
            let section = section.trim_matches('"');
            current = section.strip_prefix(".text.").map(str::to_owned);
            if let Some(symbol) = &current {
                result.entry(symbol.clone()).or_default();
            }
            file = None;
            source_line = None;
            continue;
        }
        let Some(symbol) = &current else {
            continue;
        };
        if let Some(rest) = line.strip_prefix("//## File \"") {
            if let Some((name, n)) = rest.rsplit_once("\", line ") {
                file = Some(name.into());
                source_line = n.parse().ok();
            }
            continue;
        }
        let Some(rest) = line.strip_prefix("/*") else {
            continue;
        };
        let Some((offset, body)) = rest.split_once("*/") else {
            continue;
        };
        let Ok(offset) = u64::from_str_radix(offset, 16) else {
            continue;
        };
        let body = body.trim();
        let mut tokens = body.split_whitespace();
        let Some(first) = tokens.next() else {
            continue;
        };
        let mnemonic = if first.starts_with('@') {
            tokens.next().unwrap_or("")
        } else {
            first
        }
        .trim_end_matches(';');
        if !mnemonic.starts_with(|c: char| c.is_ascii_alphabetic()) {
            continue;
        }
        let opcode = mnemonic.split('.').next().unwrap_or("").to_owned();
        let instruction = body
            .split_once(';')
            .map_or_else(|| body.into(), |(s, _)| format!("{};", s.trim_end()));
        let f = result.entry(symbol.clone()).or_default();
        *f.opcode_counts.entry(opcode.clone()).or_default() += 1;
        let records = f.instructions.entry(offset).or_default();
        records.push(Instruction {
            offset,
            opcode,
            mnemonic: mnemonic.into(),
            instruction,
            source_file: file.clone(),
            source_line,
            sass_line: line_number + 1,
        });
        if records.len() == 2 {
            f.ambiguous_offsets.push(offset);
        }
    }
    result
}
pub(crate) fn lookup<'a>(index: &'a Index, symbol: &str, offset: u64) -> Option<&'a Instruction> {
    let rows = index.get(symbol)?.instructions.get(&offset)?;
    (rows.len() == 1).then(|| &rows[0])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_embedded_quotes_source_and_ambiguous_offsets() {
        let text = ".section\t.text.foo,\"ax\",@progbits\n//## File \"./\"stage>chs/file.spv\", line 8511\n/*0000*/ @P0 LDG.E R0, [R1];\n/*0010*/ NOP;\n/*0010*/ NOP;";
        let i = parse(text);
        let first = lookup(&i, "foo", 0).unwrap();
        assert_eq!(first.opcode, "LDG");
        assert_eq!(first.source_line, Some(8511));
        assert_eq!(first.source_file.as_deref(), Some("./\"stage>chs/file.spv"));
        assert!(lookup(&i, "foo", 16).is_none());
    }
}
