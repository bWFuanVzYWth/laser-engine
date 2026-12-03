use std::{fs, path::Path, process::Command};

type Result = std::result::Result<(), Box<dyn std::error::Error>>;

fn write_exr(
    path: &Path,
    width: usize,
    height: usize,
    pixel: impl Fn(usize, usize) -> f32,
) -> Result {
    let pixels = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .map(|(x, y)| [pixel(x, y); 3])
        .collect();
    laser_capture::Image {
        width,
        height,
        pixels,
    }
    .write(path)
    .map_err(|error| error as Box<dyn std::error::Error>)?;
    Ok(())
}

#[test]
fn equal_rmse_different_frequencies_and_local_hotspot() -> Result {
    let temp = tempfile::tempdir()?;
    let a = temp.path().join("ref.exr");
    let b = temp.path().join("test.exr");
    let tiles = temp.path().join("tiles.csv");
    let (w, h) = (96, 35);
    write_exr(&a, w, h, |_, _| 0.0)?;
    for frequency in [1, 24] {
        write_exr(&b, w, h, |x, _| {
            (2.0 + (std::f64::consts::TAU * (frequency * x) as f64 / w as f64).cos()) as f32
        })?;
        let output = Command::new(env!("CARGO_BIN_EXE_render_analysis"))
            .arg("analyze")
            .arg(&a)
            .arg(&b)
            .output()?;
        assert!(output.status.success());
        let log = std::str::from_utf8(&output.stdout)?;
        let metric = |name: &str| -> std::result::Result<f64, Box<dyn std::error::Error>> {
            Ok(log
                .split_whitespace()
                .find_map(|s| s.strip_prefix(name))
                .ok_or("missing metric")?
                .parse()?)
        };
        assert!((metric("rgb_rmse=")? - 4.5_f64.sqrt()).abs() < 1e-6);
        assert!((metric("y_dc_power=")? - 4.0).abs() < 1e-6);
        let expected = if frequency == 1 { 0.5 } else { 0.0 };
        assert!((metric("y_low_power=")? - expected).abs() < 1e-6);
        let powers: Vec<f64> = log
            .lines()
            .skip_while(|s| !s.starts_with("upper_cycles"))
            .skip(1)
            .map(|s| {
                s.rsplit(',')
                    .next()
                    .ok_or("missing power")?
                    .parse()
                    .map_err(|_| "invalid power")
            })
            .collect::<std::result::Result<_, _>>()?;
        assert!((powers.iter().sum::<f64>() - 0.5).abs() < 1e-6);
    }
    write_exr(&b, w, h, |x, y| if x >= 64 && y >= 32 { 4.0 } else { 0.0 })?;
    let output = Command::new(env!("CARGO_BIN_EXE_render_analysis"))
        .arg("analyze")
        .arg(a)
        .arg(b)
        .arg("--tiles-csv")
        .arg(&tiles)
        .output()?;
    assert!(output.status.success());
    assert!(std::str::from_utf8(&output.stdout)?.contains("tile_p100_rmse=4 x=64 y=32"));
    assert!(
        fs::read_to_string(tiles)?
            .lines()
            .any(|s| s.starts_with("64,32,96,4,"))
    );
    Ok(())
}

#[test]
fn alternating_noise_cancels_in_two_frame_mean() -> Result {
    let temp = tempfile::tempdir()?;
    let a = temp.path().join("a");
    let b = temp.path().join("b");
    fs::create_dir(&a)?;
    fs::create_dir(&b)?;
    for (i, d) in [(9, 2.0), (10, -2.0)] {
        write_exr(&a.join(format!("{i}.exr")), 2, 1, |x, _| {
            10.0 * x as f32 + d
        })?;
        write_exr(&b.join(format!("{i}.exr")), 2, 1, |x, _| 10.0 * x as f32)?;
    }
    let output = Command::new(env!("CARGO_BIN_EXE_render_analysis"))
        .arg("covariance")
        .arg(a)
        .arg(b)
        .output()?;
    assert!(output.status.success());
    let stdout = std::str::from_utf8(&output.stdout)?;
    let fields = stdout
        .lines()
        .last()
        .unwrap()
        .split(',')
        .map(str::parse::<f64>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    assert_eq!(fields.len(), 5);
    for (actual, expected) in fields.iter().zip([2., 2., -2., -2., 0.]) {
        assert!((actual - expected).abs() < 1e-12);
    }
    Ok(())
}
