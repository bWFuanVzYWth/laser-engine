"""由完整教师谱拟合 D65 四节点；按 PBRT/XYZ 响应加权逐波长恢复误差。"""
import argparse
import hashlib
import itertools
import json
import os
from pathlib import Path
import time
import numpy as np
from optimize_spectral_nodes import compile_kernel, load_data, regional_weights, interpolation


def reconstruct(truth,nm,indices):
    """与运行时一致的 log-log 区间/外推，零端点沿用线性规则。"""
    left,right,t=interpolation(nm,indices)
    lo,hi=truth[left],truth[right]
    positive=(lo>0)&(hi>0)
    values=np.exp(np.log(np.maximum(lo,np.finfo(np.float32).tiny))*(1-t[:,None])+
                  np.log(np.maximum(hi,np.finfo(np.float32).tiny))*t[:,None])
    return np.where(positive,values,np.maximum(lo+(hi-lo)*t[:,None],0))


def main():
    parser=argparse.ArgumentParser(__doc__)
    parser.add_argument('--dataset',type=Path,required=True)
    parser.add_argument('--out',type=Path,required=True)
    parser.add_argument('--teacher',type=Path,default=Path('C:/WorkSpace/sky_tracer/out/teacher_reference_safetensors_v7'))
    parser.add_argument('--cuda',type=Path,default=Path('C:/Program Files/NVIDIA GPU Computing Toolkit/CUDA/v13.4'))
    a=parser.parse_args()
    os.environ.setdefault('CUDA_PATH',str(a.cuda))
    import cupy as cp
    a.out.mkdir(parents=True,exist_ok=True)
    start=time.perf_counter()
    data=load_data(a.dataset)
    asset_path=a.teacher/'asset.json'
    asset=json.loads(asset_path.read_text(encoding='utf8'))
    assert asset['model_fingerprint_fnv1a64']==data['meta']['model']
    assert [r['checksum_fnv1a64'] for r in asset['records']]==data['meta']['source_band_checksums']
    previous_path=Path(__file__).resolve().parents[1]/'data/spectral8-fit.json'
    previous=json.loads(previous_path.read_text(encoding='utf8'))
    for filename in ['dataset.json','queries.json','total.f32']:
        source=(a.dataset/filename).resolve()
        assert hashlib.sha256(source.read_bytes()).hexdigest()==previous['sources'][str(source)],source
    # 除掉教师原真实太阳，再乘 D65。按样本归一仅改善条件数，不改变相对谱误差或插值。
    magnitude=np.max(data['transfer'],axis=0)
    valid=magnitude>0
    truth=data['transfer']/np.where(valid,magnitude,1)[None,:]
    bands=data['meta']['bands']
    nm=data['nm']
    widths=np.array([b['upper_nm']-b['lower_nm'] for b in bands])
    color=Path(__file__).resolve().parents[2]/'color/data'
    d65=np.interp(nm,np.arange(360,831,10),np.fromfile(color/'d65_normalized.f32le',dtype='<f4'))
    cie=np.fromfile(color/'cie1931_d65.f64le',dtype='<f8').reshape(471,4)[(nm-360).astype(int),:3]
    pdf=.0039398042/np.cosh(.0072*(nm-538))**2
    # E[||CIE*delta_L/p||^2] = integral(||CIE||^2*delta_L^2/p)。不是乘 p。
    # 保持逐波长可加损失，不借助积分后的 RGB/XYZ 正负误差抵消。
    spectral=widths*d65*d65*np.sum(cie*cie,axis=1)/pdf
    energy=np.sum(truth*truth*spectral[:,None],axis=0)
    train=(data['split']=='train')&valid
    weights=regional_weights(data['region'][train])/energy[train]
    cubin=compile_kernel(Path(__file__).with_suffix('.cu'),a.out,a.cuda)
    module=cp.RawModule(path=str(cubin.resolve()))
    kernel=module.get_function('pair_costs')
    upload=lambda x:cp.asarray(np.ascontiguousarray(x,dtype=np.float32))
    pairs=np.array(list(itertools.combinations(range(41),2)),dtype=np.int32)
    args=(upload(truth[:,train]),upload(spectral),upload(weights),upload(nm),cp.asarray(pairs),
          np.int32(train.sum()),np.int32(4))
    output=cp.empty((len(pairs),4,3),dtype=cp.float64)
    kernel((len(pairs),4),(256,),(*args,output))
    costs=np.full((41,41,3),np.inf)
    for (i,j),v in zip(pairs,output.get().sum(axis=1)):costs[i,j]=v
    np.save(a.out/'pair-costs.npy',costs)
    state={(i,j):(costs[i,j,0]+costs[i,j,1],(i,j)) for i,j in pairs}
    for count in [3,4]:
        following={}
        for i in range(count-2,40):
            previous=[v for (p,end),v in state.items() if end==i]
            if not previous:continue
            loss,nodes=min(previous)
            for j in range(i+1,41):following[i,j]=(loss+costs[i,j,1],nodes+(j,))
        state=following
    loss,selected=min((v+costs[i,j,2],nodes) for (i,j),(v,nodes) in state.items())

    def evaluate(indices,split):
        take=(data['split']==split)&valid
        estimate=reconstruct(truth[:,take],nm,indices)
        error=estimate-truth[:,take]
        squared=np.sum(error*error*spectral[:,None],axis=0)/energy[take]
        regional=regional_weights(data['region'][take])
        percent=lambda values:dict(zip(['p50','p95','p99','max'],map(float,np.percentile(np.sqrt(values)*100,[50,95,99,100]))))
        rgb=error.T@data['rgb_weights']
        rgb_ref=truth[:,take].T@data['rgb_weights']
        rgb_error=np.sum(rgb*rgb,axis=1)/np.maximum(np.sum(rgb_ref*rgb_ref,axis=1),1e-30)
        return dict(samples=int(take.sum()),relative_spectral_mse=float(regional@squared),
                    spectral_percent=percent(squared),rgb_percent=percent(rgb_error),
                    regions={r:percent(squared[data['region'][take]==r]) for r in sorted(set(data['region'][take]))})

    cpu=evaluate(selected,'train')['relative_spectral_mse']
    if abs(cpu-loss)>max(1e-9,.001*cpu):raise RuntimeError(f'GPU/CPU objective mismatch: {loss} vs {cpu}')
    objective='Equal-region mean per-pose relative PBRT/XYZ-weighted spectral reconstruction error under D65: integral(||CIE_XYZ||^2*(D65*(T_hat-T))^2/p_PBRT d_lambda) / integral(||CIE_XYZ||^2*(D65*T)^2/p_PBRT d_lambda). Diagonal single-wavelength estimator second-moment proxy; no integrated RGB/XYZ cancellation, not an exact four-lane stratified-packet optimum. Production log-log interpolation/zero-endpoint rules and extrapolation.'
    picked=dict(indices=list(map(int,selected)),nodes_nm=nm[list(selected)].tolist(),train=evaluate(selected,'train'))
    (a.out/'selection.json').write_text(json.dumps(dict(objective=objective,selected=picked),indent=2),encoding='utf8')
    picked.update(selection=evaluate(selected,'selection'),blind=evaluate(selected,'blind'))
    baselines={name:dict(nodes_nm=list(nodes),blind=evaluate(tuple(int(np.where(nm==v)[0][0]) for v in nodes),'blind'))
               for name,nodes in [('legacy4',[450,510,580,650]),('uniform4',[400,520,640,760]),
                                  ('previous8',[430,450,490,550,570,610,650,670])]}
    report=dict(objective=objective,selected=picked,baselines=baselines,gpu_train=float(loss),cpu_train=cpu,
                method='GPU FP32 interval reconstruction, FP64 block reductions without atomics; dynamic programming globally minimizes the computed additive four-node training objective on the 41-band grid. Selection/blind sets are diagnostics only, never used to choose nodes.',
                scope='Frozen full-multiple-scattering teacher samples, not live solver error or physical ground truth; 380..780 nm grid only. All nonzero spectra retained, seven regions equally weighted. D65 source is fixed, not fitted. XYZ response and analytic PBRT visible PDF enter only the spectral loss, not the runtime illumination or transport.',
                model=data['meta']['model'],source_band_checksums=data['meta']['source_band_checksums'],
                seconds=time.perf_counter()-start,sources={str(p):hashlib.sha256(p.read_bytes()).hexdigest() for p in
                [a.dataset/'dataset.json',a.dataset/'queries.json',a.dataset/'total.f32',Path(__file__),Path(__file__).with_suffix('.cu'),color/'d65_normalized.f32le',color/'cie1931_d65.f64le',asset_path,previous_path]})
    (a.out/'report.json').write_text(json.dumps(report,indent=2),encoding='utf8')
    print(json.dumps(report,indent=2),flush=True)


if __name__=='__main__':main()
