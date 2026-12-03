// SPDX-License-Identifier: GPL-3.0-only
//! 从安装或显式缓存读取 descriptor；不随工具分发 NVIDIA 的 schema。
use crate::{Result, container::slice, sha256, write_json};
use prost::Message;
use prost_reflect::{DescriptorPool, DynamicMessage, ReflectMessage, Value};
use serde_json::{Value as Json, json};
use std::{collections::BTreeMap, path::Path};

const PROFILE: [(&str, &str); 5] = [
    (
        "Gfx/Messages/Common.proto",
        "2e777bb0f314e51dd7dc9fd34d01ba76674c1bee60171a7b376293d582625d50",
    ),
    (
        "Gfx/Messages/Objects.proto",
        "1af17ecf3d8498babaa89104ed38f8c6b68f325e6abb64c3621827e0f630890b",
    ),
    (
        "Gfx/Messages/EventParameters.proto",
        "25a3af4480554bad0df9f75bed50d81d37b10a30a3b9ea1794b4ad33965678b6",
    ),
    (
        "ShaderProfiler/Messages/Report.proto",
        "1b5b15f5a0d2bd8180577f3e87988563aa6d9e2d46532bbf93872b98884a32d8",
    ),
    (
        "WarpViz.proto",
        "d248c69b587b6c67e8c22c5c485b70ef70e55d0a92498b744ac8ef9b4fc1b0a8",
    ),
];
fn varint(data: &[u8], cursor: &mut usize) -> Result<u64> {
    let mut value = 0;
    for shift in (0..70).step_by(7) {
        let byte = slice(data, *cursor, 1)?[0];
        *cursor += 1;
        if shift == 63 && byte > 1 {
            return Err("protobuf varint overflow".into());
        }
        value |= u64::from(byte & 127) << shift;
        if byte < 128 {
            return Ok(value);
        }
    }
    Err("unterminated protobuf varint".into())
}
fn descriptor_at(data: &[u8], start: usize) -> Result<&[u8]> {
    let mut cursor = start;
    while cursor < data.len() {
        let mut next = cursor;
        let key = varint(data, &mut next)?;
        if !matches!(key >> 3, 1..=12 | 14) {
            break;
        }
        match key & 7 {
            0 => {
                varint(data, &mut next)?;
            }
            1 => next = next.checked_add(8).ok_or("descriptor offset overflow")?,
            2 => {
                let size = usize::try_from(varint(data, &mut next)?)?;
                next = next.checked_add(size).ok_or("descriptor length overflow")?;
            }
            5 => next = next.checked_add(4).ok_or("descriptor offset overflow")?,
            _ => break,
        }
        if next > data.len() || next - start > 100_000 {
            break;
        }
        cursor = next;
    }
    Ok(&data[start..cursor])
}

/// 校验五个精确 hash，按依赖顺序装载 schema，并在输出目录保存来源与副本。
pub fn load(host: Option<&Path>, cache: Option<&Path>, out: &Path) -> Result<DescriptorPool> {
    let mut found = BTreeMap::<String, (Vec<u8>, Option<usize>)>::new();
    let source;
    if let Some(dir) = cache {
        for (name, _) in PROFILE {
            found.insert(
                name.into(),
                (
                    std::fs::read(dir.join(name.replace('/', "__") + ".pb"))?,
                    None,
                ),
            );
        }
        source = json!({"kind":"explicitDescriptorCache","path":dir});
    } else {
        let path = host
            .ok_or("supply --nsight-host or --schema-dir")?
            .join("Plugins/WarpVizPlugin/WarpVizPlugin.dll");
        let data = std::fs::read(&path)?;
        source = json!({"kind":"embeddedPluginDescriptors","path":path,"bytes":data.len(),"sha256":sha256(&data)});
        for start in 0..data.len().saturating_sub(3) {
            if data[start] != 10 || !(1..=127).contains(&data[start + 1]) {
                continue;
            }
            let n = usize::from(data[start + 1]);
            let Some(name) = data
                .get(start + 2..start + 2 + n)
                .and_then(|x| std::str::from_utf8(x).ok())
            else {
                continue;
            };
            if !PROFILE.iter().any(|(p, _)| *p == name) {
                continue;
            }
            if let Ok(encoded) = descriptor_at(&data, start)
                && let Ok(d) = prost_types::FileDescriptorProto::decode(encoded)
            {
                if d.name.as_deref() != Some(name) || d.message_type.is_empty() {
                    continue;
                }
                if let Some((old, _)) = found.get(name)
                    && old != encoded
                {
                    return Err(format!("ambiguous descriptor: {name}").into());
                }
                found.insert(name.into(), (encoded.to_vec(), Some(start)));
            }
        }
    }
    let mut pool = DescriptorPool::new();
    let mut evidence = Vec::new();
    for (name, expected) in PROFILE {
        let (data, offset) = found
            .get(name)
            .ok_or_else(|| format!("missing descriptor: {name}"))?;
        let hash = sha256(data);
        if hash != expected {
            return Err(format!("unreviewed descriptor: {name} SHA256={hash}").into());
        }
        pool.add_file_descriptor_proto(prost_types::FileDescriptorProto::decode(data.as_slice())?)?;
        let target = name.replace('/', "__") + ".pb";
        std::fs::write(out.join(&target), data)?;
        evidence.push(json!({"name":name,"sha256":hash,"bytes":data.len(),"sourceOffset":offset,"path":target}));
    }
    write_json(
        &out.join("manifest.json"),
        &json!({"profile":"wrpv10-reviewed-wire-v1","source":source,"descriptors":evidence}),
    )?;
    Ok(pool)
}

/// 解码且逐层拒绝未知字段、缺失 required 字段，避免错误地接受新版 wire 语义。
pub fn trace(pool: &DescriptorPool, data: &[u8]) -> Result<DynamicMessage> {
    let d = pool
        .get_message_by_name("NV.WarpViz.PbTraceData")
        .ok_or("trace descriptor missing")?;
    let m = DynamicMessage::decode(d, data)?;
    validate(&m)?;
    Ok(m)
}
fn validate(m: &DynamicMessage) -> Result<()> {
    if m.unknown_fields().next().is_some() {
        return Err(format!("unreviewed fields in {}", m.descriptor().full_name()).into());
    }
    for f in m.descriptor().fields() {
        if f.is_required() && !m.has_field(&f) {
            return Err(format!("missing required field {}", f.full_name()).into());
        }
    }
    fn child(v: &Value) -> Result<()> {
        match v {
            Value::Message(m) => validate(m)?,
            Value::List(v) => {
                for x in v {
                    child(x)?;
                }
            }
            Value::Map(v) => {
                for x in v.values() {
                    child(x)?;
                }
            }
            _ => {}
        };
        Ok(())
    }
    for (_, v) in m.fields() {
        child(v)?;
    }
    Ok(())
}

pub(crate) fn field<'a>(m: &'a DynamicMessage, name: &str) -> Option<&'a Value> {
    m.fields()
        .find_map(|(f, v)| (f.name() == name).then_some(v))
}
pub(crate) fn message<'a>(m: &'a DynamicMessage, name: &str) -> Option<&'a DynamicMessage> {
    match field(m, name)? {
        Value::Message(v) => Some(v),
        _ => None,
    }
}
pub(crate) fn messages<'a>(
    m: &'a DynamicMessage,
    name: &str,
) -> impl Iterator<Item = &'a DynamicMessage> {
    let values = match field(m, name) {
        Some(Value::List(v)) => v.as_slice(),
        _ => &[],
    };
    values.iter().filter_map(|v| match v {
        Value::Message(m) => Some(m),
        _ => None,
    })
}
pub(crate) fn number(m: &DynamicMessage, name: &str) -> Option<u64> {
    match field(m, name)? {
        Value::U64(v) => Some(*v),
        Value::U32(v) => Some(u64::from(*v)),
        Value::I32(v) => u64::try_from(*v).ok(),
        Value::I64(v) => u64::try_from(*v).ok(),
        Value::EnumNumber(v) => u64::try_from(*v).ok(),
        _ => None,
    }
}
pub(crate) fn text<'a>(m: &'a DynamicMessage, name: &str) -> Option<&'a str> {
    match field(m, name)? {
        Value::String(v) => Some(v),
        _ => None,
    }
}
pub(crate) fn bytes<'a>(m: &'a DynamicMessage, name: &str) -> &'a [u8] {
    match field(m, name) {
        Some(Value::Bytes(v)) => v,
        _ => &[],
    }
}
pub(crate) fn brief(m: &DynamicMessage) -> Json {
    fn value(v: &Value) -> Json {
        match v {
            Value::Message(m) => brief(m),
            Value::Bytes(v) => json!({"bytes":v.len(),"sha256":sha256(v)}),
            Value::List(v) => {
                if v.len() <= 100 {
                    v.iter().map(value).collect()
                } else {
                    json!({"count":v.len(),"first":v.iter().take(5).map(value).collect::<Vec<_>>()})
                }
            }
            Value::Map(v) => json!({"count":v.len()}),
            Value::Bool(v) => json!(v),
            Value::U32(v) => json!(v),
            Value::U64(v) => json!(v),
            Value::I32(v) => json!(v),
            Value::I64(v) => json!(v),
            Value::F32(v) => json!(v),
            Value::F64(v) => json!(v),
            Value::String(v) => json!(v),
            Value::EnumNumber(v) => json!(v),
        }
    }
    m.fields()
        .map(|(f, v)| {
            let result = if let (prost_reflect::Kind::Enum(e), Value::EnumNumber(n)) = (f.kind(), v)
            {
                e.get_value(*n)
                    .map(|e| json!(e.name()))
                    .unwrap_or_else(|| json!({"unknownEnumNumber":n}))
            } else {
                value(v)
            };
            (f.name().to_owned(), result)
        })
        .collect()
}
