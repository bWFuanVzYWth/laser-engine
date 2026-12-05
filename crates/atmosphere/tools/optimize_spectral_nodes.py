"""对当前D65/log-log连续谱重建拟合八节点：GPU代价、动态规划种子和多起点离散搜索。"""
import argparse
import ctypes as ct
import hashlib
import itertools
import json
import os
from pathlib import Path
import time
import numpy as np


def compile_kernel(source, out, cuda):
    """直接调用已安装NVRTC生成本机cubin；不用CuPy自带的CUDA12编译器，不改Python环境。"""
    dll_dir = os.add_dll_directory(str(cuda/'bin/x64'))
    try:
        builtins = ct.CDLL(str(cuda/'bin/x64/nvrtc-builtins64_134.dll'))
        lib = ct.CDLL(str(cuda/'bin/x64/nvrtc64_130_0.dll'))
        lib.nvrtcCreateProgram.argtypes = [ct.POINTER(ct.c_void_p), ct.c_char_p, ct.c_char_p,
                                          ct.c_int, ct.c_void_p, ct.c_void_p]
        lib.nvrtcCompileProgram.argtypes = [ct.c_void_p, ct.c_int, ct.POINTER(ct.c_char_p)]
        for name in ['nvrtcGetProgramLogSize', 'nvrtcGetCUBINSize']:
            getattr(lib, name).argtypes = [ct.c_void_p, ct.POINTER(ct.c_size_t)]
        for name in ['nvrtcGetProgramLog', 'nvrtcGetCUBIN']:
            getattr(lib, name).argtypes = [ct.c_void_p, ct.c_void_p]
        lib.nvrtcDestroyProgram.argtypes = [ct.POINTER(ct.c_void_p)]
        program = ct.c_void_p()
        code = lib.nvrtcCreateProgram(ct.byref(program), source.read_bytes(), b'spectral_fit.cu', 0, None, None)
        if code:
            raise RuntimeError(f'nvrtcCreateProgram: {code}')
        try:
            import cupy as cp
            device = cp.cuda.runtime.getDeviceProperties(0)
            arch = f'--gpu-architecture=sm_{device["major"]}{device["minor"]}'.encode()
            options = (ct.c_char_p*2)(arch, b'--std=c++17')
            status = lib.nvrtcCompileProgram(program, len(options), options)
            size = ct.c_size_t()
            lib.nvrtcGetProgramLogSize(program, ct.byref(size))
            message = ct.create_string_buffer(size.value)
            lib.nvrtcGetProgramLog(program, message)
            (out/'cuda.log').write_bytes(message.value)
            if status:
                raise RuntimeError(f'NVRTC {status}: {message.value.decode()}')
            lib.nvrtcGetCUBINSize(program, ct.byref(size))
            binary = ct.create_string_buffer(size.value)
            if lib.nvrtcGetCUBIN(program, binary):
                raise RuntimeError('nvrtcGetCUBIN failed')
            target = out/'spectral_fit.cubin'
            target.write_bytes(binary.raw)
            return target
        finally:
            lib.nvrtcDestroyProgram(ct.byref(program))
    finally:
        dll_dir.close()


def regional_weights(labels):
    """七区域等权，区域内部样本等权；避免明亮/数量多的白昼独占目标。"""
    regions, counts = np.unique(labels, return_counts=True)
    return np.array([1/(len(regions)*counts[np.flatnonzero(regions == r)[0]]) for r in labels])


def load_data(path):
    meta = json.loads((path/'dataset.json').read_text(encoding='utf-8'))
    plan = json.loads((path/'queries.json').read_text(encoding='utf-8'))
    data = np.fromfile(path/'total.f32', dtype='<f4').reshape(meta['array_shape']).astype(float)
    assert data.shape[0] == 41 and np.isfinite(data).all() and (data >= 0).all()
    nm = np.array([b['center_nm'] for b in meta['bands']])
    solar = np.array([b['solar_irradiance_w_m2'] for b in meta['bands']])
    widths = np.array([b['upper_nm']-b['lower_nm'] for b in meta['bands']])
    color = Path(__file__).resolve().parents[2]/'color/data'
    cie = np.fromfile(color/'cie1931_d65.f64le', dtype='<f8').reshape(471, 4)[(nm-360).astype(int), :3]
    d65 = np.interp(nm, np.arange(360, 831, 10), np.fromfile(color/'d65_normalized.f32le', dtype='<f4'))
    matrix = np.array([[3.2409699419, -1.5373831776, -.4986107603],
                       [-.9692436363, 1.8759675015, .0415550574], [.0556300797, -.2039769589, 1.0569715142]])
    transfer = data/solar[:, None]
    rgb_weights = (d65*widths)[:, None]*cie @ matrix.T
    spectral = np.sum(cie*cie, axis=1)*(d65*widths)**2
    reference = transfer.T @ rgb_weights
    norm = np.sum(reference*reference, axis=1)
    energy = np.sum(transfer*transfer*spectral[:, None], axis=0)
    return dict(meta=meta, nm=nm, transfer=transfer, logs=np.log(np.maximum(transfer, 1e-30)),
                rgb_weights=rgb_weights, spectral=spectral, reference=reference, norm=norm, energy=energy,
                split=np.array([v['split'] for v in plan['labels']]), region=np.array([v['region'] for v in plan['labels']]))


def interpolation(nm, indices):
    nodes = nm[list(indices)]
    k = np.clip(np.searchsorted(nodes, nm, side='right')-1, 0, len(nodes)-2)
    return np.asarray(indices)[k], np.asarray(indices)[k+1], np.log(nm/nodes[k])/np.log(nodes[k+1]/nodes[k])


class GpuCost:
    """数组和编译模块由本次拟合独占；每块写独立代价，CPU合并小型结果，无原子累加。"""
    def __init__(self, data, cubin):
        import cupy as cp
        self.cp, self.nm = cp, data['nm']
        self.module = cp.RawModule(path=str(cubin.resolve()))
        self.pair_kernel = self.module.get_function('pair_costs')
        self.candidate_kernel = self.module.get_function('candidate_costs')
        take = (data['split'] == 'train') & (data['norm'] > 1e-16)
        self.samples = int(take.sum())
        region = regional_weights(data['region'][take])
        upload = lambda v: cp.asarray(np.ascontiguousarray(v, dtype=np.float32))
        self.logs = upload(data['logs'][:, take])
        self.truth = upload(data['transfer'][:, take])
        self.spectral = upload(data['spectral'])
        self.rgb_weights = upload(data['rgb_weights'])
        self.normalizer = upload(region / data['energy'][take])
        self.rgb_normalizer = upload(region / data['norm'][take])
        self.log_nm = upload(np.log(self.nm))
        self.tiles = 4
        self.evaluations = 0

    def pair_costs(self):
        pairs = np.array(list(itertools.combinations(range(41), 2)), dtype=np.int32)
        pair_buffer = self.cp.asarray(pairs)
        output = self.cp.empty((len(pairs), self.tiles, 3), dtype=self.cp.float64)
        self.pair_kernel((len(pairs), self.tiles), (256,),
                         (self.logs, self.truth, self.spectral, self.normalizer, self.log_nm,
                          pair_buffer, np.int32(self.samples), np.int32(self.tiles), output))
        costs = output.get().sum(axis=1)
        result = np.full((41, 41, 3), np.inf)
        for (a, b), value in zip(pairs, costs):
            result[a, b] = value
        return result

    def score(self, candidates):
        indices = [interpolation(self.nm, c) for c in candidates]
        left = self.cp.asarray(np.array([v[0] for v in indices], dtype=np.int32))
        right = self.cp.asarray(np.array([v[1] for v in indices], dtype=np.int32))
        fraction = self.cp.asarray(np.array([v[2] for v in indices], dtype=np.float32))
        output = self.cp.empty((len(candidates), self.tiles), dtype=self.cp.float64)
        self.candidate_kernel((len(candidates), self.tiles), (256,),
                              (self.logs, self.truth, self.spectral, self.rgb_weights,
                               self.normalizer, self.rgb_normalizer, left, right, fraction,
                               np.int32(self.samples), np.int32(self.tiles), output))
        self.evaluations += len(candidates)
        return np.nan_to_num(output.get().sum(axis=1), nan=np.inf, posinf=np.inf, neginf=np.inf)


def dynamic_seeds(costs):
    """对计算得到的可加光谱损失求全局DP最优；不同末两节点提供搜索种子。非复合目标全局证明。"""
    state = {(a, b): (costs[a, b, 0]+costs[a, b, 1], (a, b))
             for a, b in itertools.combinations(range(41), 2)}
    for count in range(3, 9):
        next_state = {}
        for a in range(count-2, 40):
            previous = [v for (q, end), v in state.items() if end == a and np.isfinite(v[0])]
            if not previous:
                continue
            best = min(previous)
            for b in range(a+1, 41):
                next_state[a, b] = (best[0]+costs[a, b, 1], best[1]+(b,))
        state = next_state
    ordered = sorted((loss+costs[a, b, 2], nodes) for (a, b), (loss, nodes) in state.items())
    return [nodes for loss, nodes in ordered[:24] if np.isfinite(loss)]


def refine(gpu, seed):
    """完整41节点网格上的多轮逐坐标搜索；保持八个严格递增节点，不声称复合目标全局最优。"""
    nodes = list(seed)
    score = gpu.score([nodes])[0]
    trace = [float(score)]
    for iteration in range(12):
        changed = False
        for lane in range(8):
            lo = nodes[lane-1]+1 if lane else 0
            hi = nodes[lane+1] if lane < 7 else 41
            candidates = [tuple(nodes[:lane]+[v]+nodes[lane+1:]) for v in range(lo, hi)]
            scores = gpu.score(candidates)
            best = int(np.argmin(scores))
            if scores[best] < score*(1-1e-7):
                nodes, score, changed = list(candidates[best]), scores[best], True
        trace.append(float(score))
        if not changed:
            break
    return tuple(nodes), trace


def evaluate(data, indices, split):
    take = (data['split'] == split) & (data['norm'] > 1e-16)
    left, right, t = interpolation(data['nm'], indices)
    estimate = np.maximum(np.exp(data['logs'][left][:, take]*(1-t[:, None])
                                  + data['logs'][right][:, take]*t[:, None])-1e-30, 0)
    error = estimate-data['transfer'][:, take]
    rgb = error.T @ data['rgb_weights']
    rgb_error = np.sum(rgb*rgb, axis=1)/data['norm'][take]
    spectrum_error = np.sum(error*error*data['spectral'][:, None], axis=0)/data['energy'][take]
    weight = regional_weights(data['region'][take])
    percentiles = lambda v: dict(zip(['p50', 'p95', 'p99', 'max'], map(float, np.percentile(np.sqrt(v)*100, [50, 95, 99, 100]))))
    return dict(samples=int(take.sum()), objective=float(weight @ (rgb_error+.25*spectrum_error)),
                relative_rgb_mse=float(weight @ rgb_error), relative_spectral_mse=float(weight @ spectrum_error),
                rgb_percent=percentiles(rgb_error), spectral_percent=percentiles(spectrum_error),
                regions={r: dict(rgb_percent=percentiles(rgb_error[data['region'][take] == r]),
                                 spectral_percent=percentiles(spectrum_error[data['region'][take] == r]))
                         for r in sorted(set(data['region'][take]))})


def main():
    p = argparse.ArgumentParser(__doc__)
    p.add_argument('--dataset', type=Path, required=True)
    p.add_argument('--out', type=Path, required=True)
    p.add_argument('--cuda', type=Path, default=Path('C:/Program Files/NVIDIA GPU Computing Toolkit/CUDA/v13.4'))
    a = p.parse_args()
    os.environ.setdefault('CUDA_PATH', str(a.cuda))
    a.out.mkdir(parents=True, exist_ok=True)
    start = time.perf_counter()
    data = load_data(a.dataset)
    cubin = compile_kernel(Path(__file__).with_suffix('.cu'), a.out, a.cuda)
    gpu = GpuCost(data, cubin)
    costs = gpu.pair_costs()
    np.save(a.out/'pair-costs.npy', costs)
    uniform, historical = tuple(range(2, 31, 4)), (4, 7, 10, 14, 15, 20, 25, 31)
    dp_seeds = dynamic_seeds(costs)
    first = dp_seeds[0]
    dp_loss = sum(costs[a, b, 1] for a, b in zip(first, first[1:]))
    dp_loss += costs[first[0], first[1], 0] + costs[first[-2], first[-1], 2]
    cpu_dp_loss = evaluate(data, first, 'train')['relative_spectral_mse']
    if abs(dp_loss-cpu_dp_loss) > max(1e-10, .001*cpu_dp_loss):
        raise RuntimeError('DP segment costs disagree with independent CPU reconstruction')
    seeds = list(dict.fromkeys(dp_seeds+[uniform, historical]))
    ranking = gpu.score(seeds)
    starts = list(dict.fromkeys([seeds[int(i)] for i in np.argsort(ranking)[:4]]+[uniform, historical]))
    traces = []
    candidates = list(seeds)
    for seed in starts:
        best, trace = refine(gpu, seed)
        candidates.append(best)
        traces.append(dict(start=data['nm'][list(seed)].tolist(), nodes_nm=data['nm'][list(best)].tolist(), loss=trace))
        print(f'refined {data["nm"][list(best)].tolist()}: {trace[-1]:.8g}', flush=True)
    candidates = list(dict.fromkeys(candidates))
    selection = [dict(indices=list(nodes), nodes_nm=data['nm'][list(nodes)].tolist(),
                      selection=evaluate(data, nodes, 'selection')) for nodes in candidates]
    selected = min(selection, key=lambda c: c['selection']['objective'])
    cpu_train = evaluate(data, selected['indices'], 'train')['objective']
    gpu_train = float(gpu.score([selected['indices']])[0])
    if abs(gpu_train-cpu_train) > max(1e-10, .001*cpu_train):
        raise RuntimeError(f'GPU/CPU objective mismatch: {gpu_train} != {cpu_train}')
    objective = 'Equal region mean of relative squared linear-BT709 error + 0.25 * relative squared CIE-response-weighted spectral error, under D65 and current log-log transfer reconstruction. Sample brightness invariant; RGB cancellation regularized by full spectral response.'
    # 先固化选择，再打开盲测指标；盲测不会进入DP、坐标搜索或候选排名。
    (a.out/'selection.json').write_text(json.dumps(dict(objective=objective, selected=selected), indent=2), encoding='utf-8')
    selected['blind'] = evaluate(data, selected['indices'], 'blind')
    baselines = {name: dict(nodes_nm=data['nm'][list(nodes)].tolist(), blind=evaluate(data, nodes, 'blind'))
                 for name, nodes in [('four', (7, 13, 20, 27)), ('uniform8', uniform), ('historical8', historical)]}
    report = dict(objective=objective, selected=selected, baselines=baselines,
                  candidates=selection, training_traces=traces, gpu_train=gpu_train, cpu_train=cpu_train,
                  evaluations=gpu.evaluations, seconds=time.perf_counter()-start,
                  gpu_device=gpu.cp.cuda.runtime.getDeviceProperties(0)['name'].decode(),
                  cuda_compiler=str(a.cuda), dp_loss=float(dp_loss), cpu_dp_loss=float(cpu_dp_loss),
                  method='GPU FP32 reconstruction with FP64 reductions; additive spectral DP seeds followed by multi-start coordinate search of composite loss. Global optimality only for the computed additive DP surrogate, not final composite loss.',
                  scope='Frozen full-multiple-scattering teacher, not physical truth; 41 band centers 380..780nm. No sub-band or outside-grid accuracy claim. Not live GPU-solver error or sampling noise.',
                  model=data['meta']['model'], source_band_checksums=data['meta']['source_band_checksums'],
                  sources={str(f): hashlib.sha256(f.read_bytes()).hexdigest()
                           for f in [a.dataset/'dataset.json', a.dataset/'queries.json', a.dataset/'total.f32',
                                     Path(__file__), Path(__file__).with_suffix('.cu')]})
    (a.out/'report.json').write_text(json.dumps(report, indent=2), encoding='utf-8')
    print(json.dumps(dict(nodes_nm=selected['nodes_nm'], blind=selected['blind']['rgb_percent'],
                          seconds=report['seconds'], evaluations=gpu.evaluations), indent=2), flush=True)


if __name__ == '__main__':
    main()
