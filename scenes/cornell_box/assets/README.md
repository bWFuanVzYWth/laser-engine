# 斯坦福兔与龙

扫描和重建数据由 Stanford University Computer Graphics Laboratory 提供。Stanford 3D Scanning Repository
允许研究使用和免费再分发，并要求注明来源。 [Stanford 3D Scanning Repository](https://graphics.stanford.edu/data/3Dscanrep/)

| 网格 | 上游重建文件 | 顶点 | 三角形 |
|---|---|---:|---:|
| 兔 | `bunny/reconstruction/bun_zipper.ply` | 34,834 | 69,664 |
| 龙 | `dragon_recon/dragon_vrip.ply` | 38,695 | 77,434 |

两个网格保留最大的连通部分，填补扫描边界，并检查每条边连接两个绕序相反的三角形。龙在闭合后按
0.15 mm 的容差简化。渲染时以三角形面积加权计算顶点法线，光线偏移与介质侧判断使用几何法线。

原始文件来自 [兔归档](https://graphics.stanford.edu/pub/3Dscanrep/bunny.tar.gz) 和
[龙归档](https://graphics.stanford.edu/pub/3Dscanrep/dragon/dragon_recon.tar.gz)。示例构建直接使用内嵌网格。
重新生成需要解压归档，并安装 NumPy、SciPy、mapbox-earcut 和 manifold3d。

```powershell
python scenes/cornell_box/assets/prepare_stanford.py bunny/reconstruction/bun_zipper.ply dragon_recon/dragon_vrip.ply
```
