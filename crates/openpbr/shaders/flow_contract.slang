/// 资源世代Flow身份与轻量支持查询；数值闭包由composition选择。
module flow_contract;
__exported import selection;
__exported import api;
__exported import specialized;
import support_composition;
namespace openpbr {
/// 与is_discrete_only相同的全闭包分类；Flow由资源世代证明，纯测度域不保留数值分类分支。
/// 非金属端完全吸收时，仍按金属覆盖率缩放响应。
public func is_discrete_only_flow<let flow : uint>(material : Material, incident : float4,
                                                   transmitted : float4) -> bool {
    return closure::DeltaDomain.discrete(material, incident, transmitted);
}

public func may_evaluate_flow<let flow : uint>(material : Material, normal : float3, view : float3,
                                               direction : float3, incident : float4,
                                               transmitted : float4) -> bool {
    require_flow<flow>();
    return closure::DirectionSupport.allows(material, normal, view, direction);
}

} // namespace openpbr
