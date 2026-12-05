"""从固定 Sky Tracer 物理模型导入八波段系数；不导出任何预烘焙辐亮度。"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess


EXPORT_TEST = r'''
#[cfg(test)]
mod laser_eight_band_export {
    use super::*;
    #[test]
    fn export_physical_tables() {
        let out = std::path::PathBuf::from(std::env::var_os("LASER_EIGHT_EXPORT").unwrap());
        let model = Model::earth().unwrap();
        let mut config = Config::balanced();
        config.compact_rayleigh = false;
        let names = "size_steps view sun dims offsets0 offsets1 medium solar rgb[0] rgb[1] rgb[2] rgb[3] solve extra mapping sky optical_segments[0] optical_segments[1] optical_segments[2] optical_segments[3] optical_segments[4] optical_segments[5] angular_mapping importance batch";
        let selected: Vec<usize> = std::env::var("LASER_EIGHT_INDICES").unwrap()
            .split(',').map(|v| v.parse().unwrap()).collect();
        for group in 0..2 {
            let indices = std::array::from_fn(|lane| selected[4*group+lane]);
            let wavelengths = Wavelengths {
                indices,
                wavelengths_nm: indices.map(|i| model.bands[i].info.center_nm),
                rgb: [[0.; 3]; 4],
                solar: indices.map(|i| { let b = &model.bands[i].info;
                    b.solar_irradiance_w_m2 / (b.upper_nm - b.lower_nm) }),
            };
            let medium = Medium::new(&model, &wavelengths, &config, 0.18).unwrap();
            let mut text = format!("# {} 1 RGBA32F\n", medium.data.len());
            use std::fmt::Write;
            for row in &medium.data {
                writeln!(text, "{} {} {} {}", row[0], row[1], row[2], row[3]).unwrap();
            }
            std::fs::write(out.join(format!("medium8-{group}.txt")), text).unwrap();
            let words: &[u32] = bytemuck::cast_slice(std::slice::from_ref(&medium.params));
            let mut text = String::new();
            for (key, row) in names.split_ascii_whitespace().zip(words.chunks_exact(4)) {
                write!(text, "{key}").unwrap();
                for &word in row {
                    if matches!(key, "size_steps" | "dims" | "offsets0" | "offsets1" | "solve" | "extra" | "mapping" | "sky" | "batch") {
                        write!(text, " {word}").unwrap();
                    } else {
                        write!(text, " {}", f32::from_bits(word)).unwrap();
                    }
                }
                text.push('\n');
            }
            std::fs::write(out.join(format!("params8-{group}.txt")), text).unwrap();
        }
    }
}
'''


def main():
    """临时追加仅CPU导出测试，复用原目录缓存，完成或失败后核对并恢复源码。"""
    parser = argparse.ArgumentParser(__doc__)
    parser.add_argument('--original', type=Path, required=True)
    parser.add_argument('--nodes', default='420,450,480,520,530,580,630,690')
    parser.add_argument('--fit-record', type=Path)
    args = parser.parse_args()
    nodes = list(map(int, args.nodes.split(',')))
    if len(nodes) != 8 or sorted(set(nodes)) != nodes or any(v < 380 or v > 780 or v % 10 for v in nodes):
        raise ValueError('expected eight increasing nodes on the 380..780nm/10nm grid')
    original = args.original.resolve()
    out = Path(__file__).resolve().parents[1] / 'data'
    source = original / 'crates/sky-realtime/src/lib.rs'
    before = source.read_bytes()
    patched = before + EXPORT_TEST.encode('utf-8')
    env = os.environ.copy()
    env['LASER_EIGHT_EXPORT'] = str(out)
    env['LASER_EIGHT_INDICES'] = ','.join(str((v-380)//10) for v in nodes)
    env['CARGO_BUILD_JOBS'] = '4'
    source.write_bytes(patched)
    try:
        subprocess.run(['cargo', 'test', '--release', '-p', 'sky-realtime', '--lib',
                        'laser_eight_band_export', '--', '--nocapture'],
                       cwd=original, env=env, check=True)
    finally:
        if source.read_bytes() != patched:
            raise RuntimeError('original source changed during export; refusing to overwrite it')
        source.write_bytes(before)
    experiment = original / 'out/teacher_realtime_refit_v7/counts/search.json'
    study = json.loads(experiment.read_text(encoding='utf-8'))
    selected = {c['id']: c for c in study['baselines']
                if c['id'] in ['CURRENT_RT4', 'U8_equal', 'U8_fit']}
    numerics = original / 'docs/numerics.md'
    record = {
        'original_commit': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=original, text=True).strip(),
        'wavelengths_nm': nodes,
        'model': study['model'],
        'source_band_checksums': study['source_band_checksums'],
        'original_lib_sha256': hashlib.sha256(before).hexdigest(),
        'node_source': str(numerics),
        'node_source_sha256': hashlib.sha256(numerics.read_bytes()).hexdigest(),
        'documented_fitted_eight': {'wavelengths_nm': [420, 450, 480, 520, 530, 580, 630, 690],
                                   'historical_p95_percent': 0.155, 'historical_p99_percent': 0.221,
                                   'scope': 'Fitted RGB quadrature of single scattering plus ground boundary; not continuous spectral reconstruction.'},
        'experiment': str(experiment),
        'experiment_sha256': hashlib.sha256(experiment.read_bytes()).hexdigest(),
        'old_study_baselines': selected,
        'old_study_scope': 'RGB projection of direct single scattering and ground boundary; indirect held fixed. Not a full eight-band transport measurement.',
        'transport': 'Two native float4 groups; each solves all eight scattering iterations at startup. D65 source is installed during engine build; no radiance tables are imported.',
        'tables': {p.name: hashlib.sha256(p.read_bytes().replace(b'\r\n', b'\n')).hexdigest()
                   for g in range(2) for p in [out/f'medium8-{g}.txt', out/f'params8-{g}.txt']},
    }
    if args.fit_record:
        fit = json.loads(args.fit_record.read_text(encoding='utf-8'))
        if fit['selected']['nodes_nm'] != nodes:
            raise ValueError('selected nodes do not match fit report')
        record['fitting'] = {'report': str(args.fit_record.resolve()),
                             'sha256': hashlib.sha256(args.fit_record.read_bytes()).hexdigest(),
                             'objective': fit['objective'], 'selected': fit['selected']}
        record['historical_node_source'] = record['node_source']
        record['node_source'] = str(args.fit_record.resolve())
        record['node_source_sha256'] = hashlib.sha256(args.fit_record.read_bytes()).hexdigest()
    (out/'spectral8-provenance.json').write_text(json.dumps(record, indent=2), encoding='utf-8')


if __name__ == '__main__':
    main()
