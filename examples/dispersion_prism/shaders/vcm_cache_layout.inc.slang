// 与宿主 sppm::Settings::photon_bytes 对应。键后依次是光路顶点、排序后的查询数据及目录。
static const uint VCM_VERTEX_BYTES = 80u;
static const uint VCM_QUERY_BYTES = 16u;
static const uint VCM_KEY_BITS = 31u;
static const uint VCM_KEY_LIMIT = 1u << VCM_KEY_BITS;
static const uint VCM_DIRECTORY_SHIFT = 17u;
static const uint VCM_DIRECTORY_ENTRIES = (VCM_KEY_LIMIT >> VCM_DIRECTORY_SHIFT) + 1u;

func vcm_address(uint sorted_count, uint slot) -> uint {
    return 8u * sorted_count + VCM_VERTEX_BYTES * slot;
}

func vcm_query_base(uint sorted_count, uint vertex_slots) -> uint {
    return vcm_address(sorted_count, vertex_slots);
}

func vcm_directory_base(uint sorted_count, uint vertex_slots) -> uint {
    return vcm_query_base(sorted_count, vertex_slots) + VCM_QUERY_BYTES * vertex_slots;
}
