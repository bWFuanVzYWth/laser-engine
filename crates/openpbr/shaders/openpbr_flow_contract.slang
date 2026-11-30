/// 资源世代Flow身份与轻量支持查询；数值闭包由composition选择。
module openpbr_flow_contract;
__exported import openpbr_selection;
__exported import openpbr_api;
__exported import openpbr_specialized;
import openpbr_support_composition;
namespace openpbr {
/// 与is_discrete_only相同的全闭包分类；Flow由资源世代证明，纯测度域不保留数值分类分支。
/// 混合金属的非金属null proposal仍保留原metalness判定，不能把它当成纯金属。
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
