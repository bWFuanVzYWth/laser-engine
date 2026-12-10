"""按教师拟合节点导入一组四通道物理系数；只导入物性，启动时仍完整求解多重散射。"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
from import_eight_bands import EXPORT_TEST


def main():
    parser=argparse.ArgumentParser(__doc__)
    parser.add_argument('--original',type=Path,required=True)
    parser.add_argument('--fit-record',type=Path,required=True)
    args=parser.parse_args()
    fit=json.loads(args.fit_record.read_text(encoding='utf8'))
    nodes=list(map(int,fit['selected']['nodes_nm']))
    assert len(nodes)==4 and nodes==sorted(set(nodes)) and all(380<=n<=780 and n%10==0 for n in nodes)
    original=args.original.resolve()
    out=Path(__file__).resolve().parents[1]/'data'
    source=original/'crates/sky-realtime/src/lib.rs'
    before=source.read_bytes()
    test=EXPORT_TEST.replace('laser_eight_band_export','laser_four_band_export').replace('0..2','0..1')
    test=test.replace('medium8-','medium4-').replace('params8-','params4-')
    patched=before+test.encode('utf8')
    env=os.environ.copy()
    env.update(LASER_EIGHT_EXPORT=str(out),LASER_EIGHT_INDICES=','.join(str((n-380)//10) for n in nodes),CARGO_BUILD_JOBS='4')
    source.write_bytes(patched)
    try:
        subprocess.run(['cargo','test','--release','-p','sky-realtime','--lib','laser_four_band_export','--','--nocapture'],cwd=original,env=env,check=True)
    finally:
        if source.read_bytes()!=patched:raise RuntimeError('original source changed during export; refusing to overwrite')
        source.write_bytes(before)
    record=dict(wavelengths_nm=nodes,model=fit['model'],source_band_checksums=fit['source_band_checksums'],
                original_commit=subprocess.check_output(['git','rev-parse','HEAD'],cwd=original,text=True).strip(),
                original_lib_sha256=hashlib.sha256(before).hexdigest(),
                transport='One native float4, full 40-height/160-sun grid and eight scattering iterations solved at startup; fixed D65 source, no baked radiance imported.',
                fitting=dict(objective=fit['objective'],report_sha256=hashlib.sha256(args.fit_record.read_bytes()).hexdigest(),selected=fit['selected']),
                tables={n:hashlib.sha256((out/n).read_bytes().replace(b'\r\n',b'\n')).hexdigest() for n in ['medium4-0.txt','params4-0.txt']})
    (out/'spectral4-provenance.json').write_text(json.dumps(record,indent=2),encoding='utf8')
    (out/'spectral4-fit.json').write_bytes(args.fit_record.read_bytes())


if __name__=='__main__':main()
