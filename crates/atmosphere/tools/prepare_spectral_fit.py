"""从旧完整教师LUT生成互斥的新训练、选择和盲测查询；不改写教师资源。"""
import argparse
import json
from pathlib import Path
import subprocess
import numpy as np


def horizon(height):
    return -np.degrees(np.arcsin(np.sqrt(height*(12720+height))/(6360+height)))


def make_queries():
    """各样本独立太阳/海拔姿态；七种物理区域均衡，种子与旧拟合完全不同。"""
    queries, labels = [], []
    regions = ['daylight', 'aureole', 'sunset', 'twilight', 'high_shadow', 'upper_space', 'ground_day']
    for split, count, seed in [('train', 512, 2026120508),
                                ('selection', 256, 2026120518), ('blind', 512, 2026120528)]:
        rng = np.random.default_rng(seed)
        for region in regions:
            for i in range(count):
                h = float(np.exp(rng.uniform(np.log(.001), np.log(35))))
                sun = float(rng.uniform(10, 87))
                az = float(rng.uniform(0, 360))
                if region == 'high_shadow':
                    h = float(rng.uniform(20, 119.9))
                    sun = float(horizon(h)+rng.uniform(-5, 3))
                elif region == 'upper_space':
                    h = float(np.exp(rng.uniform(np.log(90), np.log(36000))))
                    sun = float(rng.uniform(-18, 88))
                elif region == 'sunset':
                    sun = float(rng.uniform(-2, 5))
                elif region == 'twilight':
                    sun = float(rng.uniform(-18, -2))
                view = float(np.clip(horizon(h)+np.exp(rng.uniform(np.log(.01), np.log(85))), -90, 90))
                if region == 'ground_day':
                    view = float(rng.uniform(-89.9, horizon(h)-.02))
                elif region == 'aureole':
                    angle, phi = np.radians([np.exp(rng.uniform(np.log(.15), np.log(4))), rng.uniform(0, 360)])
                    s = np.radians(sun)
                    direction = np.array([np.cos(s), 0, np.sin(s)])*np.cos(angle)
                    direction += (np.array([0, 1, 0])*np.cos(phi)
                                  + np.array([-np.sin(s), 0, np.cos(s)])*np.sin(phi))*np.sin(angle)
                    view = float(np.degrees(np.arcsin(np.clip(direction[2], -1, 1))))
                    az = float(np.degrees(np.arctan2(direction[1], direction[0])) % 360)
                q = dict(altitude_km=h, sun_elevation_deg=sun,
                         view_elevation_deg=view, relative_azimuth_deg=az)
                queries.append({k: float(np.float32(v)) for k, v in q.items()})
                labels.append(dict(split=split, region=region, pose=f'{split}-{region}-{i}'))
    assert len({(q['altitude_km'], q['sun_elevation_deg']) for q in queries}) == len(queries)
    return dict(kind='d65_spectral_reconstruction_queries_v1', queries=queries, labels=labels,
                adjacent_pairs=[], images=[], seed_policy='Independent RNG seed per split; all solar/altitude poses unique.')


def main():
    """复用原CPU读取器逐带核对checksum，生成含全部散射阶数的total.f32。"""
    p = argparse.ArgumentParser(__doc__)
    p.add_argument('--original', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    a = p.parse_args()
    a.out.mkdir(parents=True, exist_ok=True)
    query_file = a.out/'queries.json'
    query_file.write_text(json.dumps(make_queries(), separators=(',', ':')), encoding='utf-8')
    subprocess.run([str(a.original/'target/release/sky-baker.exe'), 'reference', 'spectra',
                    str(a.original/'out/teacher_reference_safetensors_v7'), '--queries', str(query_file.resolve()),
                    '--out', str((a.out/'spectra').resolve()), '--steps', '256', '--threads', '16'],
                   cwd=a.original, check=True)


if __name__ == '__main__':
    main()
