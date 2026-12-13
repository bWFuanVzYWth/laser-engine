// SPDX-FileCopyrightText: Copyright (c) 2026 linlin
// SPDX-License-Identifier: GPL-3.0-only
//! 已有 Nsight WRPV v10/v11 捕获的 CPU 离线分析；不启动捕获、回放或 GPU。
pub mod analysis;
pub mod container;
pub mod correlation;
mod debug;
mod elf;
pub mod nvperf;
mod pc;
mod sass;
pub mod schema;
pub mod shaders;

use std::path::Path;

/// 格式、I/O 或原生 host 库诊断；缺失的测量不能替换为零。
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// 小写 SHA-256，供输入、schema 和导出对象的证据链使用。
pub fn sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 写入可审阅 JSON；调用方先保证输出目录全新或为空。
pub fn write_json(path: &Path, value: &impl serde::Serialize) -> Result<()> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    std::fs::write(path, bytes)?;
    Ok(())
}
