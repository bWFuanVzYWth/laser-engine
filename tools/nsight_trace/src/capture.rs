// SPDX-License-Identifier: GPL-3.0-only
//! 显式运行的 GPU Trace 采集助手；与离线分析程序分离。
use clap::{Parser, ValueEnum};
use nsight_trace::{Result, write_json};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Mode {
    Pc,
    Counters,
}

#[derive(Parser)]
#[command(about = "Prepare a reproducible Nsight capture; --run launches the target")]
struct Args {
    #[arg(long, hide = true)]
    job: Option<PathBuf>,
    #[arg(long, required_unless_present = "job")]
    ngfx: Option<PathBuf>,
    #[arg(long, required_unless_present = "job")]
    exe: Option<PathBuf>,
    #[arg(long, required_unless_present = "job")]
    dir: Option<PathBuf>,
    #[arg(long, default_value = "", allow_hyphen_values = true)]
    args: String,
    /// 原样传给 ngfx --env 的目标环境，不依赖 UAC 继承。值写入采集计划，勿放密钥。
    #[arg(long)]
    target_env: Option<String>,
    #[arg(long, required_unless_present = "job")]
    out: Option<PathBuf>,
    #[arg(long, value_enum, default_value = "pc")]
    mode: Mode,
    #[arg(long, default_value = "Ada")]
    architecture: String,
    /// 不指定时由 F11 开始捕获；headless 程序应按 submit 触发。
    #[arg(long, conflicts_with = "start_after_frames")]
    start_after_submits: Option<u32>,
    #[arg(long)]
    start_after_frames: Option<u32>,
    #[arg(long, conflicts_with = "limit_to_frames")]
    limit_to_submits: Option<u32>,
    /// 缺省捕获三帧。详细 counter 的 multi-pass 要求以帧为结束条件。
    #[arg(long)]
    limit_to_frames: Option<u32>,
    #[arg(long, default_value_t = 1000)]
    max_duration_ms: u32,
    /// 保存这些仓库的 revision、工作区状态与补丁，允许重复。
    #[arg(long)]
    repo: Vec<PathBuf>,
    #[arg(long)]
    run: bool,
    #[arg(long, requires = "run")]
    admin: bool,
}

#[derive(Serialize, Deserialize)]
struct Job {
    ngfx: PathBuf,
    dir: PathBuf,
    out: PathBuf,
    arguments: Vec<String>,
    revision: String,
}

fn hash_file(path: &Path) -> Result<Value> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buf = [0u8; 65536];
    let mut bytes = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        bytes += n as u64;
    }
    let hash: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok(json!({"path":path,"bytes":bytes,"sha256":hash}))
}

fn git(repo: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()?;
    if !out.status.success() {
        return Err(format!("git failed in {}", repo.display()).into());
    }
    Ok(String::from_utf8(out.stdout)?)
}

fn elevated() -> bool {
    #[cfg(windows)]
    {
        Command::new("powershell.exe").args(["-NoProfile","-NonInteractive","-Command",
        "[Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)"])
        .output().is_ok_and(|o|o.status.success() && String::from_utf8_lossy(&o.stdout).trim()=="True")
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn gpu_status() -> Value {
    match Command::new("nvidia-smi").args([
        "--query-gpu=name,uuid,driver_version,pstate,clocks.current.sm,clocks.current.memory,temperature.gpu,power.draw",
        "--format=csv,noheader,nounits"
    ]).output() {
        Ok(o) => json!({"exitCode":o.status.code(),"stdout":String::from_utf8_lossy(&o.stdout),"stderr":String::from_utf8_lossy(&o.stderr)}),
        Err(e) => json!({"unavailable":e.to_string()}),
    }
}

fn run_job(path: &Path) -> Result<()> {
    let job: Job = serde_json::from_slice(&fs::read(path)?)?;
    let version = Command::new(&job.ngfx).arg("--version").output()?;
    let log = File::create(job.out.join("capture.log"))?;
    let token = elevated();
    write_json(
        &job.out.join("started.json"),
        &json!({"elevated":token,"processId":std::process::id(),
        "ngfxVersionStdout":String::from_utf8_lossy(&version.stdout),"ngfxVersionStderr":String::from_utf8_lossy(&version.stderr),
        "ngfxVersionExit":version.status.code(),"gpuStatusBefore":gpu_status()}),
    )?;
    let status = Command::new(&job.ngfx)
        .args(&job.arguments)
        .current_dir(&job.dir)
        .env("LASER_SHADER_EVIDENCE_DIR", job.out.join("shader-evidence"))
        .env("LASER_CAPTURE_REVISION", &job.revision)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log))
        .status()?;
    let mut captures = Vec::new();
    for entry in fs::read_dir(job.out.join("captures"))? {
        let p = entry?.path();
        if p.extension().is_some_and(|e| e == "ngfx-gputrace") {
            captures.push(hash_file(&p)?);
        }
    }
    write_json(
        &job.out.join("result.json"),
        &json!({"elevated":token,"exitCode":status.code(),"captures":captures,"gpuStatusAfter":gpu_status()}),
    )?;
    if !status.success() || captures.is_empty() {
        return Err("Nsight did not produce a successful capture; see capture.log".into());
    }
    Ok(())
}

fn elevate(job: &Path) -> Result<()> {
    if !cfg!(windows) {
        return Err("--admin requires Windows".into());
    }
    // 路径经环境变量传入静态脚本，不将用户参数拼成 PowerShell 代码。
    let status=Command::new("powershell.exe").args(["-NoProfile","-NonInteractive","-Command",
        "$ErrorActionPreference='Stop'; $p=Start-Process -FilePath $env:LASER_CAPTURE_HELPER -ArgumentList @('--job', ('\"'+$env:LASER_CAPTURE_JOB+'\"')) -Verb RunAs -WindowStyle Hidden -Wait -PassThru; exit $p.ExitCode"])
        .env("LASER_CAPTURE_HELPER",std::env::current_exe()?).env("LASER_CAPTURE_JOB",job).status()?;
    if !status.success() {
        return Err(format!(
            "elevated helper exited with {}; inspect result.json and capture.log",
            status
        )
        .into());
    }
    Ok(())
}

fn execute(a: Args) -> Result<()> {
    if let Some(job) = a.job {
        return run_job(&job);
    }
    let ngfx = fs::canonicalize(a.ngfx.unwrap())?;
    let exe = fs::canonicalize(a.exe.unwrap())?;
    let dir = fs::canonicalize(a.dir.unwrap())?;
    let out = a.out.unwrap();
    // create_dir 保证不覆盖既有捕获或计划。
    fs::create_dir(&out)?;
    let out = fs::canonicalize(out)?;
    fs::create_dir(out.join("captures"))?;
    let mut repos = Vec::new();
    for (i, repo) in a.repo.iter().enumerate() {
        let revision = git(repo, &["rev-parse", "HEAD"])?;
        let status = git(repo, &["status", "--porcelain=v1"])?;
        let patch = git(repo, &["diff", "HEAD", "--binary"])?;
        let file = format!("repo-{i}.patch");
        fs::write(out.join(&file), patch)?;
        let mut untracked = Vec::new();
        for name in
            git(repo, &["ls-files", "--others", "--exclude-standard", "-z"])?.split_terminator('\0')
        {
            let dest = out.join(format!("repo-{i}-untracked")).join(name);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(repo.join(name), &dest)?;
            untracked.push(hash_file(&dest)?);
        }
        repos.push(json!({"path":fs::canonicalize(repo)?,"revision":revision.trim(),"status":status,"patch":file,"untracked":untracked}));
    }
    let mut arguments = vec![
        "--activity".into(),
        "GPU Trace Profiler".into(),
        "--platform".into(),
        "Windows".into(),
        "--exe".into(),
        exe.to_string_lossy().into_owned(),
        "--dir".into(),
        dir.to_string_lossy().into_owned(),
        "--args".into(),
        a.args,
        "--output-dir".into(),
        out.join("captures").to_string_lossy().into_owned(),
        "--max-duration-ms".into(),
        a.max_duration_ms.to_string(),
        "--architecture".into(),
        a.architecture,
        "--metric-set-name".into(),
        "Throughput Metrics".into(),
        "--collect-screenshot".into(),
        "0".into(),
        "--verbose".into(),
    ];
    if let Some(env) = a.target_env {
        arguments.extend(["--env".into(), env]);
    }
    let frames = a
        .limit_to_frames
        .or(a.limit_to_submits.is_none().then_some(3));
    if let Some(n) = frames {
        arguments.extend(["--limit-to-frames".into(), n.to_string()]);
    } else if let Some(n) = a.limit_to_submits {
        arguments.extend(["--limit-to-submits".into(), n.to_string()]);
    }
    if let Some(n) = a.start_after_submits {
        arguments.extend(["--start-after-submits".into(), n.to_string()]);
    } else if let Some(n) = a.start_after_frames {
        arguments.extend(["--start-after-frames".into(), n.to_string()]);
    } else {
        arguments.push("--start-after-hotkey".into());
    }
    match a.mode {
        Mode::Pc => arguments.push("--real-time-shader-profiler".into()),
        Mode::Counters => {
            arguments.extend(["--real-time-shader-profiler".into(), "0".into()]);
            if frames.is_some() {
                arguments.push("--multi-pass-metrics".into());
            }
        }
    }
    let job = Job {
        ngfx,
        dir,
        out: out.clone(),
        arguments,
        revision: serde_json::to_string(&repos)?,
    };
    write_json(
        &out.join("plan.json"),
        &json!({"formatVersion":1,"mode":format!("{:?}",a.mode),"multiPassEnabled":matches!(a.mode,Mode::Counters)&&frames.is_some(),"job":job,
        "target":hash_file(&exe)?,"repositories":repos,
        "requirements":["freeze camera, resolution, scene, animation, RNG and warmup across passes",
            "keep shader pipeline and external debug collection enabled",
            "PC mode and detailed counters are separate captures; do not subtract unrelated captures",
            "shader-evidence requires a target built with this engine; missing evidence remains unavailable"],
        "untrackedFiles":"nonignored files are copied and hashed; ignored runtime assets must be frozen separately"}),
    )?;
    let path = out.join("job.json");
    write_json(&path, &job)?;
    println!("Capture plan: {}", out.join("plan.json").display());
    if a.run {
        if a.admin {
            elevate(&path)?;
        } else {
            run_job(&path)?;
        }
    }
    Ok(())
}

fn main() {
    if let Err(e) = execute(Args::parse()) {
        eprintln!("{e}");
        std::process::exit(2);
    }
}
