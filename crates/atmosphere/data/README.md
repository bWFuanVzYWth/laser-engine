# Earth / balanced 大气标定

来自 simple_engine `ed33c3ed6c93` 的 atmosphere，物理模型源自 Sky Tracer 的 sky-realtime，版本为 `9e9430d52c50aa3df97fdf0fb6515abc67f44bef`。以下两份文本以十进制保存原始 earth.zip 数据。medium 每行四个采样分量，params 每行一个具名参数组。表中校验值对应构建时还原的小端字节。宿主直接上传小端介质表，按 32 位字还原参数。SkyView 的五组拟合系数取自同版本 mapping_fit.json 的 sky 字段。

| 文件 | 内容 | SHA-256 |
| --- | --- | --- |
| medium.txt | 12,474 行 float4，包括消光、散射、相函数和求积节点 | be1ae66c600c6df21ea730cd24b10bb88b9f6dfa00200539a4cc65420c7aefb5 |
| params.txt | 400 B，Earth/balanced v63 参数，含四波长至线性 Rec.2020 的标定列 | fa3defbf0e576edac74525f286e787b418ddefbce42718ee2299feaf834e763b |

模型半径 6360 km，大气厚度 120 km，波长依次为 450、510、580、650 nm。输入长度以 km 计，地形接口以米计。四波长用于输运，太阳谱加权的 RGB 透射用于合成。辐亮度在送入项目的线性 BT.709 渲染目标时通过 color 模块转换。
