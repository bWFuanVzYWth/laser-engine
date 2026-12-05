"""用旧实验的完整41波段辐亮度，独立检查四/八节点的D65传输重建误差。"""
import argparse
import hashlib
import json
from pathlib import Path
import numpy as np


def stats(values):
    """保留长尾，不截断相对误差；百分数统计。"""
    return dict(zip(['p50', 'p95', 'p99', 'max'],
                    map(float, np.percentile(values * 100, [50, 95, 99, 100]))))


def main():
    """只验证光谱重建误差，不将它冒充实时求解或采样噪声/性能测量。"""
    parser = argparse.ArgumentParser(__doc__)
    parser.add_argument('--dataset', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    args = parser.parse_args()
    meta = json.loads((args.dataset/'dataset.json').read_text(encoding='utf-8'))
    plan = json.loads((args.dataset/'queries.json').read_text(encoding='utf-8'))
    data = np.fromfile(args.dataset/'total.f32', dtype='<f4').reshape(meta['array_shape']).astype(float)
    assert np.isfinite(data).all() and (data >= 0).all()
    nm = np.array([b['center_nm'] for b in meta['bands']])
    widths = np.array([b['upper_nm']-b['lower_nm'] for b in meta['bands']])
    solar = np.array([b['solar_irradiance_w_m2'] for b in meta['bands']])
    transfer = data / solar[:, None]
    color = Path(__file__).resolve().parents[2]/'color/data'
    cie = np.fromfile(color/'cie1931_d65.f64le', dtype='<f8').reshape(471, 4)
    cmf = cie[(nm-360).astype(int), :3]
    d65 = np.interp(nm, np.arange(360, 831, 10),
                    np.fromfile(color/'d65_normalized.f32le', dtype='<f4'))
    matrix = np.array([[3.2409699419, -1.5373831776, -0.4986107603],
                       [-0.9692436363, 1.8759675015, 0.0415550574],
                       [0.0556300797, -0.2039769589, 1.0569715142]])
    weights = d65 * widths
    reference = (transfer * weights[:, None]).T @ cmf @ matrix.T
    norm = np.linalg.norm(reference, axis=1)
    split = np.array([v['split'] for v in plan['labels']])
    region = np.array([v['region'] for v in plan['labels']])
    selected = (split != 'train') & (split != 'visual') & (norm > 1e-8)
    if not selected.any():
        raise ValueError('dataset has no numerical holdout samples')
    result = {'scope': 'Reconstruction only on frozen full-transport 41-band total radiance, including multiple scattering. D65 reillumination; 380..780nm reference grid, no sub-band claim. Not a GPU solver, sampling-noise or performance measurement.',
              'model': meta['model'], 'holdout_samples': int(selected.sum()),
              'excluded': 'train and visual labels; reference RGB norm <=1e-8',
              'variants': {}}
    fitted = json.loads((Path(__file__).resolve().parents[1]/'data/spectral8-provenance.json').read_text())['wavelengths_nm']
    for name, nodes in [('four', [450, 510, 580, 650]),
                        ('eight_uniform', list(range(400, 681, 40))),
                        ('eight_historical', [420, 450, 480, 520, 530, 580, 630, 690]),
                        ('eight_refitted', fitted)]:
        indices = np.array([np.flatnonzero(nm == v)[0] for v in nodes])
        k = np.clip(np.searchsorted(nodes, nm, side='right')-1, 0, len(nodes)-2)
        nodes = np.array(nodes)
        t = np.log(nm/nodes[k]) / np.log(nodes[k+1]/nodes[k])
        sample = np.log(np.maximum(transfer[indices], 1e-30))
        estimate = np.maximum(np.exp(sample[k]*(1-t[:, None])+sample[k+1]*t[:, None])-1e-30, 0)
        estimate[:, (transfer[indices] == 0).all(axis=0)] = 0
        rgb = (estimate * weights[:, None]).T @ cmf @ matrix.T
        error = np.linalg.norm(rgb-reference, axis=1) / np.maximum(norm, 1e-30)
        result['variants'][name] = {'nodes_nm': nodes.tolist(),
            'relative_rgb_l2_percent': stats(error[selected]),
            'regions': {r: stats(error[selected & (region == r)])
                        for r in sorted(set(region[selected]))}}
    result['sha256'] = {str(p): hashlib.sha256(p.read_bytes()).hexdigest() for p in
                        [args.dataset/'dataset.json', args.dataset/'queries.json',
                         args.dataset/'total.f32', color/'cie1931_d65.f64le',
                         color/'d65_normalized.f32le']}
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(result, indent=2), encoding='utf-8')
    print(json.dumps({k: v['relative_rgb_l2_percent'] for k, v in result['variants'].items()}, indent=2))


if __name__ == '__main__':
    main()
