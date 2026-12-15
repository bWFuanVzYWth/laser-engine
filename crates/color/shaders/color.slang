module color;
#include "aces.slang"
#include "hsv.slang"

namespace color {
// 基色与白点依 ITU-R BT.709 / BT.2020；此处编码采用 IEC 61966-2-1 sRGB 分段函数。
// 线性互转矩阵由各自基色及共同的 D65 白点推导。
// https://www.itu.int/rec/R-REC-BT.709 · https://www.itu.int/rec/R-REC-BT.2020
// https://www.w3.org/TR/css-color-4/#predefined-sRGB
// 场景与显示采用相同原色时仍须经过 DRT。底层矩阵继续复用 LinearBt709。
public struct SceneLinearBt709 {
    private float3 rgb;
    public __init(float3 v) {
        rgb = v;
    }
    public func exposed(float exposure) -> SceneLinearBt709 {
        return SceneLinearBt709(rgb * exposure);
    }
    public func components() -> LinearBt709 {
        return LinearBt709(rgb);
    }
};

public struct DisplayLinearBt709 {
    private float3 rgb;
    public __init(float3 v) {
        rgb = v;
    }
    public func value() -> float3 {
        return rgb;
    }
    public func encode_sdr() -> Bt709 {
        return LinearBt709(saturate(rgb)).to_bt709();
    }
};

public struct Bt709 {
    private float3 _color;

    /// 从 sRGB 编码的 BT.709 基色分量构造颜色。
    public __init(float3 raw) {
        _color = raw;
    }

    /// 返回 sRGB 编码的三个分量。
    public func value() -> float3 {
        return _color;
    }

    /// 应用 sRGB 解码曲线，得到线性 BT.709。
    public func to_linear_bt709() -> LinearBt709 {
        let lower = _color * (1.0 / 12.92);
        let higher = pow(mad(_color, 1.0 / 1.055, 0.055 / 1.055), 2.4);
        return LinearBt709(select(_color <= 0.04045, lower, higher));
    }
}

public struct LinearBt709 {
    private float3 _color;

    /// 从线性 BT.709 分量构造颜色。
    public __init(float3 raw) {
        _color = raw;
    }

    /// 返回线性 BT.709 分量。
    public func value() -> float3 {
        return _color;
    }

    /// 用 sRGB 传递函数编码线性分量。
    public func to_bt709() -> Bt709 {
        let lower = _color * 12.92;
        let higher = mad(pow(_color, 1.0 / 2.4), 1.055, -0.055);
        return Bt709(select(_color <= 0.0031308, lower, higher));
    }

    /// 将 D65 线性 BT.709 转换为采用 ACES 白点的 AP1（ACEScg）。
    public func to_acescg() -> AcesCg {
        return AcesCg(
            mul(_color, float3x3(0.61309740240118837, 0.070193722469581665, 0.020615592882226998,
                                 0.33952314618410567, 0.91635387905734134, 0.10956977293813569,
                                 0.047379451414707369, 0.013452398473073918, 0.86981463417963978)));
    }

    /// 将线性分量转换到 BT.2020 基色。
    public func to_linear_bt2020() -> LinearBt2020 {
        let red = mad(0.627403896, _color.r, mad(0.329283038, _color.g, 0.043313066 * _color.b));
        let green = mad(0.069097289, _color.r, mad(0.919540395, _color.g, 0.011362316 * _color.b));
        let blue = mad(0.016391439, _color.r, mad(0.088013308, _color.g, 0.895595253 * _color.b));
        return LinearBt2020(float3(red, green, blue));
    }
}

public struct LinearBt2020 {
    private float3 _color;

    /// 从线性 BT.2020 分量构造颜色。
    public __init(float3 raw) {
        _color = raw;
    }

    /// 返回线性 BT.2020 分量。
    public func value() -> float3 {
        return _color;
    }

    /// 将线性分量转换到 BT.709 基色。
    public func to_linear_bt709() -> LinearBt709 {
        let red = mad(1.660491002, _color.r, mad(-0.587641139, _color.g, -0.072849863 * _color.b));
        let green =
            mad(-0.124550475, _color.r, mad(1.132899897, _color.g, -0.008349422 * _color.b));
        let blue = mad(-0.018150763, _color.r, mad(-0.100578898, _color.g, 1.118729661 * _color.b));
        return LinearBt709(float3(red, green, blue));
    }
}
} // namespace color
