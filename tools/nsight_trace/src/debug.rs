// SPDX-License-Identifier: GPL-3.0-only
//! NonSemantic.Shader.DebugInfo.100 的行号/作用域解析。
//! 操作数遵循 Khronos SPIRV-Headers grammar；未知、循环或歧义节点不猜源码。
use crate::Result;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) struct DebugIndex {
    pub lines: Vec<String>,
    pub locations: BTreeMap<usize, Value>,
    pub entrypoints: BTreeSet<String>,
    pub diagnostics: Vec<Value>,
    pub sources: BTreeMap<String, String>,
}
struct Op {
    line: usize,
    id: Option<String>,
    opcode: String,
    args: Vec<String>,
}
#[derive(Clone)]
struct Node {
    name: String,
    args: Vec<String>,
}
fn logical_lines(text: &str) -> Result<Vec<String>> {
    let mut lines = Vec::new();
    let mut current = String::new();
    let (mut quoted, mut escaped, mut comment) = (false, false, false);
    for ch in text.replace("\r\n", "\n").chars() {
        if ch == '\n' {
            if quoted {
                current.push_str("\\n");
            } else {
                lines.push(std::mem::take(&mut current));
            }
            escaped = false;
            comment = false;
            continue;
        }
        current.push(ch);
        if comment {
            continue;
        }
        if !quoted && ch == ';' {
            comment = true;
        } else if escaped {
            escaped = false;
        } else if quoted && ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            quoted = !quoted;
        }
    }
    if quoted {
        return Err("unterminated SPIR-V string".into());
    }
    if !current.is_empty() {
        lines.push(current);
    }
    Ok(lines)
}
fn source(
    id: &str,
    nodes: &BTreeMap<String, Node>,
    strings: &BTreeMap<String, String>,
) -> Option<String> {
    let n = nodes.get(id)?;
    if n.name != "DebugSource" {
        return None;
    }
    strings.get(n.args.first()?).cloned()
}
fn scope(
    id: &str,
    nodes: &BTreeMap<String, Node>,
    strings: &BTreeMap<String, String>,
) -> Option<Value> {
    let mut seen = BTreeSet::new();
    let mut at = Some(id);
    let mut result =
        json!({"function":null,"functionId":null,"functionSourceFile":null,"sourceFile":null});
    while let Some(id) = at {
        if !seen.insert(id) {
            return None;
        }
        let n = nodes.get(id)?;
        let (src, parent) = match n.name.as_str() {
            "DebugFunction" | "DebugTypeComposite" => {
                if n.name == "DebugFunction" && result["functionId"].is_null() {
                    result["function"] = json!(strings.get(n.args.first()?));
                    result["functionId"] = json!(id);
                    result["functionSourceFile"] = json!(source(n.args.get(2)?, nodes, strings));
                }
                (n.args.get(2)?, n.args.get(5).map(String::as_str))
            }
            "DebugLexicalBlock" => (n.args.first()?, n.args.get(3).map(String::as_str)),
            "DebugLexicalBlockDiscriminator" => {
                (n.args.first()?, n.args.get(2).map(String::as_str))
            }
            "DebugCompilationUnit" => (n.args.get(2)?, None),
            _ => return None,
        };
        if result["sourceFile"].is_null() {
            result["sourceFile"] = json!(source(src, nodes, strings));
        }
        at = parent;
    }
    Some(result)
}
fn inline(
    id: Option<&str>,
    nodes: &BTreeMap<String, Node>,
    scopes: &BTreeMap<String, Value>,
    constants: &BTreeMap<String, u32>,
) -> Option<Vec<Value>> {
    let mut at = id;
    let mut seen = BTreeSet::new();
    let mut result = Vec::new();
    while let Some(id) = at {
        if !seen.insert(id) {
            return None;
        }
        let n = nodes.get(id)?;
        if n.name == "DebugInfoNone" {
            break;
        }
        if n.name != "DebugInlinedAt" {
            return None;
        }
        let mut row = scopes.get(n.args.get(1)?)?.clone();
        row["sourceLine"] = json!(constants.get(n.args.first()?).filter(|n| **n != 0));
        row["inlinedAtId"] = json!(id);
        result.push(row);
        at = n.args.get(2).map(String::as_str);
    }
    Some(result)
}
pub(crate) fn parse(text: &str) -> Result<DebugIndex> {
    let lines = logical_lines(text)?;
    let mut ops = Vec::new();
    let mut strings = BTreeMap::new();
    let mut imports = BTreeSet::new();
    let mut types = BTreeSet::new();
    let mut constants = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut diagnostics = Vec::new();
    let mut entrypoints = BTreeSet::new();
    for (i, line) in lines.iter().enumerate() {
        let s = line.trim();
        if s.is_empty() || s.starts_with(';') {
            continue;
        }
        let (id, rest) = if s.starts_with('%') {
            let Some((id, rest)) = s.split_once('=') else {
                continue;
            };
            (Some(id.trim().to_owned()), rest.trim())
        } else {
            (None, s)
        };
        let (opcode, payload) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        if !opcode.starts_with("Op") {
            continue;
        }
        if let Some(id) = &id
            && !seen.insert(id.clone())
        {
            return Err("duplicate SPIR-V result id".into());
        }
        let args = payload
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        match opcode {
            "OpString" | "OpExtInstImport" => {
                if let Some(id) = &id {
                    let mut escaped = String::new();
                    for c in payload.chars() {
                        if c <= '\u{1f}' {
                            use std::fmt::Write;
                            write!(escaped, "\\u{:04x}", u32::from(c))?;
                        } else {
                            escaped.push(c);
                        }
                    }
                    let value: String = serde_json::from_str(&escaped)?;
                    if opcode == "OpString" {
                        strings.insert(id.clone(), value);
                    } else if value == "NonSemantic.Shader.DebugInfo.100" {
                        imports.insert(id.clone());
                    } else if value.starts_with("NonSemantic.Shader.DebugInfo.") {
                        return Err("unsupported shader debug profile".into());
                    }
                }
            }
            "OpTypeInt" => {
                if args.first().is_some_and(|v| v == "32")
                    && let Some(id) = &id
                {
                    types.insert(id.clone());
                }
            }
            "OpConstant" => {
                if let (Some(id), Some(ty), Some(n)) = (&id, args.first(), args.get(1))
                    && types.contains(ty)
                {
                    let n = n
                        .strip_prefix("0x")
                        .map(|v| u32::from_str_radix(v, 16))
                        .unwrap_or_else(|| n.parse());
                    if let Ok(n) = n {
                        constants.insert(id.clone(), n);
                    }
                }
            }
            "OpEntryPoint" => {
                if let Some(id) = args.get(1) {
                    entrypoints.insert(id.clone());
                }
            }
            _ => {}
        }
        ops.push(Op {
            line: i + 1,
            id,
            opcode: opcode.into(),
            args,
        });
    }
    if imports.is_empty() {
        return Err("SPIR-V lacks NonSemantic.Shader.DebugInfo.100".into());
    }
    let mut nodes = BTreeMap::new();
    let mut events = BTreeMap::new();
    for op in &ops {
        if op.opcode != "OpExtInst" || !op.args.get(1).is_some_and(|id| imports.contains(id)) {
            continue;
        }
        let Some(name) = op.args.get(2) else {
            continue;
        };
        let args = op.args[3..].to_vec();
        let arity = match name.as_str() {
            "DebugInfoNone" | "DebugNoScope" | "DebugNoLine" => Some((0, 0)),
            "DebugSource" => Some((1, 2)),
            "DebugCompilationUnit" => Some((4, 4)),
            "DebugFunction" => Some((9, 10)),
            "DebugLexicalBlock" => Some((4, 5)),
            "DebugLexicalBlockDiscriminator" => Some((3, 3)),
            "DebugTypeComposite" => Some((9, usize::MAX)),
            "DebugInlinedAt" => Some((2, 3)),
            "DebugScope" => Some((1, 2)),
            "DebugLine" => Some((5, 5)),
            "DebugFunctionDefinition" => Some((2, 2)),
            _ => None,
        };
        if arity.is_some_and(|(a, b)| args.len() < a || args.len() > b) {
            events.insert(op.line, None);
            diagnostics.push(json!({"logicalLine":op.line,"reason":"invalid debug operand count"}));
            continue;
        }
        let node = Node {
            name: name.clone(),
            args,
        };
        if let Some(id) = &op.id {
            nodes.insert(id.clone(), node.clone());
        }
        events.insert(op.line, Some(node));
    }
    let scopes = nodes
        .keys()
        .filter_map(|id| scope(id, &nodes, &strings).map(|v| (id.clone(), v)))
        .collect::<BTreeMap<_, _>>();
    let mut locations = BTreeMap::new();
    let (mut function, mut scope_id, mut inline_id, mut location) = (
        None::<String>,
        None::<String>,
        None::<String>,
        None::<Value>,
    );
    let mut in_block = false;
    for op in &ops {
        match op.opcode.as_str() {
            "OpFunction" => {
                function = op.id.clone();
                in_block = false;
                scope_id = None;
                inline_id = None;
                location = None;
            }
            "OpLabel" => {
                in_block = true;
                scope_id = None;
                inline_id = None;
                location = None;
            }
            _ => {}
        }
        if let Some(event) = events.get(&op.line) {
            match event {
                None => {
                    scope_id = None;
                    inline_id = None;
                    location = None;
                }
                Some(n)
                    if ["DebugScope", "DebugNoScope", "DebugLine", "DebugNoLine"]
                        .contains(&n.name.as_str()) =>
                {
                    if !in_block {
                        scope_id = None;
                        inline_id = None;
                        location = None;
                        diagnostics.push(json!({"logicalLine":op.line,"reason":"debug state outside basic block"}));
                    } else {
                        match n.name.as_str() {
                            "DebugScope" => {
                                scope_id = n.args.first().cloned();
                                inline_id = n.args.get(1).cloned();
                            }
                            "DebugNoScope" => {
                                scope_id = None;
                                inline_id = None;
                            }
                            "DebugNoLine" => location = None,
                            "DebugLine" => {
                                let path = source(&n.args[0], &nodes, &strings);
                                let values = n.args[1..]
                                    .iter()
                                    .map(|id| constants.get(id).copied())
                                    .collect::<Option<Vec<_>>>();
                                location = match (path, values) {
                                    (Some(path), Some(v))
                                        if v[1] >= v[0] && (v[1] != v[0] || v[3] >= v[2]) =>
                                    {
                                        Some(
                                            json!({"sourceFile":path,"sourceLine":(v[0]>0).then_some(v[0]),"sourceLineEnd":(v[1]>0).then_some(v[1]),"sourceColumn":v[2],"sourceColumnEnd":v[3]}),
                                        )
                                    }
                                    _ => None,
                                };
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        if let Some(function) = &function {
            let scope = scope_id.as_ref().and_then(|id| scopes.get(id));
            let chain = inline(inline_id.as_deref(), &nodes, &scopes, &constants);
            let mut row=scope.cloned().unwrap_or_else(||json!({"function":null,"functionId":null,"functionSourceFile":null,"sourceFile":null}));
            row["sourceLine"] = Value::Null;
            row["logicalLine"] = json!(op.line);
            row["spirvFunction"] = json!(function);
            row["inlinedCallChain"] = json!(chain);
            if let Some(location) = &location
                && let (Some(dst), Some(src)) = (row.as_object_mut(), location.as_object())
            {
                dst.extend(src.clone());
            }
            row["status"] = json!(
                if (scope_id.is_some() && scope.is_none()) || chain.is_none() {
                    "partial"
                } else if !row["sourceLine"].is_null() {
                    "located"
                } else if scope.is_some() {
                    "scopeOnly"
                } else {
                    "unavailable"
                }
            );
            locations.insert(op.line, row);
        }
        if [
            "OpBranch",
            "OpBranchConditional",
            "OpSwitch",
            "OpReturn",
            "OpReturnValue",
            "OpKill",
            "OpUnreachable",
            "OpTerminateInvocation",
            "OpIgnoreIntersectionKHR",
            "OpTerminateRayKHR",
            "OpEmitMeshTasksEXT",
            "OpFunctionEnd",
        ]
        .contains(&op.opcode.as_str())
        {
            in_block = false;
            scope_id = None;
            inline_id = None;
            location = None;
        }
        if op.opcode == "OpFunctionEnd" {
            function = None;
        }
    }
    let sources = nodes
        .values()
        .filter(|n| n.name == "DebugSource")
        .filter_map(|n| {
            Some((
                strings.get(n.args.first()?)?.clone(),
                strings.get(n.args.get(1)?)?.clone(),
            ))
        })
        .collect();
    Ok(DebugIndex {
        lines,
        locations,
        entrypoints,
        diagnostics,
        sources,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn multiline_strings_keep_logical_instruction_numbering() {
        let lines =
            logical_lines("; header\n%a = OpString \"one\ntwo\"\n%b = OpLoad %int %p\n").unwrap();
        assert_eq!(lines.len(), 3);
        assert!(lines[1].contains("one\\ntwo"));
        assert!(lines[2].contains("OpLoad"));
        assert!(logical_lines("%a = OpString \"unterminated").is_err());
    }
}
