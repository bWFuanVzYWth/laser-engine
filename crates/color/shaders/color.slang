module color;

namespace color {
public struct Bt709 {
    private float3 _color;

    public __init(float3 raw) {
        _color = raw;
    }

    public func value() -> float3 {
        return _color;
    }

    public func to_linear_bt709() -> LinearBt709 {
        let lower = _color * (1.0 / 12.92);
        let higher = pow(_color * (1.0 / 1.055) + (0.055 / 1.055), 2.4);
        return LinearBt709(select(_color <= 0.04045, lower, higher));
    }
}

public struct LinearBt709 {
    private float3 _color;

    public __init(float3 raw) {
        _color = raw;
    }

    public func value() -> float3 {
        return _color;
    }

    public func to_bt709() -> Bt709 {
        let lower = _color * 12.92;
        let higher = pow(_color, 1.0 / 2.4) * 1.055 - 0.055;
        return Bt709(select(_color <= 0.0031308, lower, higher));
    }

    public func to_linear_bt2020() -> LinearBt2020 {
        let red = mad(0.627403896, _color.r, mad(0.329283038, _color.g, 0.043313066 * _color.b));
        let green = mad(0.069097289, _color.r, mad(0.919540395, _color.g, 0.011362316 * _color.b));
        let blue = mad(0.016391439, _color.r, mad(0.088013308, _color.g, 0.895595253 * _color.b));
        return LinearBt2020(float3(red, green, blue));
    }
}

public struct LinearBt2020 {
    private float3 _color;

    public __init(float3 raw) {
        _color = raw;
    }

    public func value() -> float3 {
        return _color;
    }

    public func to_linear_bt709() -> LinearBt709 {
        let red = mad(1.660491002, _color.r, mad(-0.587641139, _color.g, -0.072849863 * _color.b));
        let green =
            mad(-0.124550475, _color.r, mad(1.132899897, _color.g, -0.008349422 * _color.b));
        let blue = mad(-0.018150763, _color.r, mad(-0.100578898, _color.g, 1.118729661 * _color.b));
        return LinearBt709(float3(red, green, blue));
    }
}
} // namespace color
