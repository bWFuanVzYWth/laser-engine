# Water Caustic 资产

原场景由 Benedikt Bitterli 发布，采用 CC0。使用其 PBRT v4 包中的 `scene-v4.pbrt`、
`models/Mesh001.ply` 和 `models/Mesh000.ply`。 [作者场景页](https://benedikt-bitterli.me/resources/) · [原始下载](https://benedikt-bitterli.me/resources/pbrt-v4/water-caustic.zip) · [原始许可](LICENSE.txt)

`water.mesh` 以小端存储顶点数、每顶点的 XYZ 和法线，以及每三角形的三个 u16 顶点索引和一个 u16
材质编号。保留 64,359 个顶点和 103,487 个三角形，水面两个网格的 Y 方向变换已烘入。构建与渲染
直接使用内嵌网格。解压原始包后可用 Python 标准库重新生成。

```powershell
python examples/spectral_caustics/assets/water_caustic/prepare.py water-caustic/scene-v4.pbrt
```
