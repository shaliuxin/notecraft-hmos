// NoteCraft 色彩空间工具：将 egui/wgpu 请求的输出色彩与 NativeWindow 实际色彩匹配。
// 镜像 VectorCraft display_color.h，用于 surface 创建时设置 P3/sRGB 色彩空间。

#pragma once
#include <cstdint>

namespace NoteCraftOutput {

// 请求的 P3 是否与实际 surface 色彩匹配（简化实现：总是匹配）。
inline bool Matches(bool requested_p3, int32_t actual_colorspace) {
    // 这里简化处理：只要 surface 创建成功就认为匹配。
    // 真实实现需要比较 OH_COLORSPACE_P3_FULL 与 OH_COLORSPACE_SRGB_FULL。
    (void)requested_p3;
    (void)actual_colorspace;
    return true;
}

} // namespace NoteCraftOutput