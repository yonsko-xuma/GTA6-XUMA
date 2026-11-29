#include "xuma/xuma.hpp"

#include <windows.h>
#include <d3d12.h>
#include <d3dcompiler.h>
#include <dxgi1_6.h>
#include <wrl/client.h>

#include <algorithm>
#include <array>
#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <deque>
#include <iomanip>
#include <iostream>
#include <sstream>
#include <string>
#include <vector>

namespace {

using Microsoft::WRL::ComPtr;

constexpr UINT kWinWidth = 1280;
constexpr UINT kWinHeight = 720;
constexpr UINT kBackBufferCount = 3;
constexpr std::size_t kZoneCount = 16; // 4x4 World Streaming Grid
constexpr std::uint32_t kTexSize = 256; // 256x256 RGBA8 procedural zone texture (256 KiB each)
constexpr std::uint64_t kMiB = 1024ULL * 1024ULL;
constexpr std::uint64_t kZonePayloadBytes = 12ULL * kMiB; // 16 * 12 MiB = 192 MiB logical buffers + textures
constexpr UINT kMaxQuadsPerFrame = 8192;

// Compact 5x7 ASCII bitmap font (32..126) baked into an R8G8B8A8 D3D12 texture (zero GDI flicker!)
static const std::uint8_t kFont5x7[95][7] = {
    {0x00,0x00,0x00,0x00,0x00,0x00,0x00}, // ' '
    {0x04,0x04,0x04,0x04,0x04,0x00,0x04}, // '!'
    {0x0A,0x0A,0x00,0x00,0x00,0x00,0x00}, // '"'
    {0x0A,0x1F,0x0A,0x0A,0x1F,0x0A,0x00}, // '#'
    {0x04,0x0F,0x14,0x0E,0x05,0x1E,0x04}, // '$'
    {0x18,0x19,0x02,0x04,0x08,0x13,0x03}, // '%'
    {0x0C,0x12,0x14,0x08,0x15,0x12,0x0D}, // '&'
    {0x04,0x04,0x00,0x00,0x00,0x00,0x00}, // '''
    {0x02,0x04,0x08,0x08,0x08,0x04,0x02}, // '('
    {0x08,0x04,0x02,0x02,0x02,0x04,0x08}, // ')'
    {0x00,0x04,0x15,0x0E,0x15,0x04,0x00}, // '*'
    {0x00,0x04,0x04,0x1F,0x04,0x04,0x00}, // '+'
    {0x00,0x00,0x00,0x00,0x04,0x04,0x08}, // ','
    {0x00,0x00,0x00,0x1F,0x00,0x00,0x00}, // '-'
    {0x00,0x00,0x00,0x00,0x00,0x0C,0x0C}, // '.'
    {0x01,0x02,0x02,0x04,0x08,0x08,0x10}, // '/'
    {0x0E,0x11,0x13,0x15,0x19,0x11,0x0E}, // '0'
    {0x04,0x0C,0x04,0x04,0x04,0x04,0x0E}, // '1'
    {0x0E,0x11,0x01,0x02,0x04,0x08,0x1F}, // '2'
    {0x1F,0x02,0x04,0x02,0x01,0x11,0x0E}, // '3'
    {0x02,0x06,0x0A,0x12,0x1F,0x02,0x02}, // '4'
    {0x1F,0x10,0x1E,0x01,0x01,0x11,0x0E}, // '5'
    {0x06,0x08,0x10,0x1E,0x11,0x11,0x0E}, // '6'
    {0x1F,0x01,0x02,0x04,0x08,0x08,0x08}, // '7'
    {0x0E,0x11,0x11,0x0E,0x11,0x11,0x0E}, // '8'
    {0x0E,0x11,0x11,0x0F,0x01,0x02,0x0C}, // '9'
    {0x00,0x0C,0x0C,0x00,0x0C,0x0C,0x00}, // ':'
    {0x00,0x0C,0x0C,0x00,0x0C,0x04,0x08}, // ';'
    {0x02,0x04,0x08,0x10,0x08,0x04,0x02}, // '<'
    {0x00,0x00,0x1F,0x00,0x1F,0x00,0x00}, // '='
    {0x08,0x04,0x02,0x01,0x02,0x04,0x08}, // '>'
    {0x0E,0x11,0x01,0x02,0x04,0x00,0x04}, // '?'
    {0x0E,0x11,0x17,0x15,0x17,0x10,0x0E}, // '@'
    {0x0E,0x11,0x11,0x1F,0x11,0x11,0x11}, // 'A'
    {0x1E,0x11,0x11,0x1E,0x11,0x11,0x1E}, // 'B'
    {0x0E,0x11,0x10,0x10,0x10,0x11,0x0E}, // 'C'
    {0x1C,0x12,0x11,0x11,0x11,0x12,0x1C}, // 'D'
    {0x1F,0x10,0x10,0x1E,0x10,0x10,0x1F}, // 'E'
    {0x1F,0x10,0x10,0x1E,0x10,0x10,0x10}, // 'F'
    {0x0E,0x11,0x10,0x17,0x11,0x11,0x0F}, // 'G'
    {0x11,0x11,0x11,0x1F,0x11,0x11,0x11}, // 'H'
    {0x0E,0x04,0x04,0x04,0x04,0x04,0x0E}, // 'I'
    {0x07,0x02,0x02,0x02,0x02,0x12,0x0C}, // 'J'
    {0x11,0x12,0x14,0x18,0x14,0x12,0x11}, // 'K'
    {0x10,0x10,0x10,0x10,0x10,0x10,0x1F}, // 'L'
    {0x11,0x1B,0x15,0x15,0x11,0x11,0x11}, // 'M'
    {0x11,0x19,0x15,0x13,0x11,0x11,0x11}, // 'N'
    {0x0E,0x11,0x11,0x11,0x11,0x11,0x0E}, // 'O'
    {0x1E,0x11,0x11,0x1E,0x10,0x10,0x10}, // 'P'
    {0x0E,0x11,0x11,0x11,0x15,0x12,0x0D}, // 'Q'
    {0x1E,0x11,0x11,0x1E,0x14,0x12,0x11}, // 'R'
    {0x0F,0x10,0x10,0x0E,0x01,0x01,0x1E}, // 'S'
    {0x1F,0x04,0x04,0x04,0x04,0x04,0x04}, // 'T'
    {0x11,0x11,0x11,0x11,0x11,0x11,0x0E}, // 'U'
    {0x11,0x11,0x11,0x11,0x11,0x0A,0x04}, // 'V'
    {0x11,0x11,0x11,0x15,0x15,0x1B,0x11}, // 'W'
    {0x11,0x11,0x0A,0x04,0x0A,0x11,0x11}, // 'X'
    {0x11,0x11,0x0A,0x04,0x04,0x04,0x04}, // 'Y'
    {0x1F,0x01,0x02,0x04,0x08,0x10,0x1F}, // 'Z'
    {0x0E,0x08,0x08,0x08,0x08,0x08,0x0E}, // '['
    {0x10,0x08,0x08,0x04,0x02,0x02,0x01}, // '\'
    {0x0E,0x02,0x02,0x02,0x02,0x02,0x0E}, // ']'
    {0x04,0x0A,0x11,0x00,0x00,0x00,0x00}, // '^'
    {0x00,0x00,0x00,0x00,0x00,0x00,0x1F}, // '_'
    {0x08,0x04,0x00,0x00,0x00,0x00,0x00}, // '`'
    {0x00,0x00,0x0E,0x01,0x0F,0x11,0x0F}, // 'a'
    {0x10,0x10,0x1E,0x11,0x11,0x11,0x1E}, // 'b'
    {0x00,0x00,0x0E,0x10,0x10,0x11,0x0E}, // 'c'
    {0x01,0x01,0x0F,0x11,0x11,0x11,0x0F}, // 'd'
    {0x00,0x00,0x0E,0x11,0x1F,0x10,0x0E}, // 'e'
    {0x06,0x08,0x1E,0x08,0x08,0x08,0x08}, // 'f'
    {0x00,0x00,0x0F,0x11,0x0F,0x01,0x0E}, // 'g'
    {0x10,0x10,0x1E,0x11,0x11,0x11,0x11}, // 'h'
    {0x04,0x00,0x0C,0x04,0x04,0x04,0x0E}, // 'i'
    {0x02,0x00,0x06,0x02,0x02,0x12,0x0C}, // 'j'
    {0x10,0x10,0x12,0x14,0x18,0x14,0x12}, // 'k'
    {0x0C,0x04,0x04,0x04,0x04,0x04,0x0E}, // 'l'
    {0x00,0x00,0x1A,0x15,0x15,0x11,0x11}, // 'm'
    {0x00,0x00,0x1E,0x11,0x11,0x11,0x11}, // 'n'
    {0x00,0x00,0x0E,0x11,0x11,0x11,0x0E}, // 'o'
    {0x00,0x00,0x1E,0x11,0x1E,0x10,0x10}, // 'p'
    {0x00,0x00,0x0F,0x11,0x0F,0x01,0x01}, // 'q'
    {0x00,0x00,0x16,0x19,0x10,0x10,0x10}, // 'r'
    {0x00,0x00,0x0F,0x10,0x0E,0x01,0x1E}, // 's'
    {0x08,0x08,0x1E,0x08,0x08,0x09,0x06}, // 't'
    {0x00,0x00,0x11,0x11,0x11,0x13,0x0D}, // 'u'
    {0x00,0x00,0x11,0x11,0x11,0x0A,0x04}, // 'v'
    {0x00,0x00,0x11,0x11,0x15,0x15,0x0A}, // 'w'
    {0x00,0x00,0x11,0x0A,0x04,0x0A,0x11}, // 'x'
    {0x00,0x00,0x11,0x11,0x0F,0x01,0x0E}, // 'y'
    {0x00,0x00,0x1F,0x02,0x04,0x08,0x1F}, // 'z'
    {0x02,0x04,0x04,0x08,0x04,0x04,0x02}, // '{'
    {0x04,0x04,0x04,0x04,0x04,0x04,0x04}, // '|'
    {0x08,0x04,0x04,0x02,0x04,0x04,0x08}, // '}'
    {0x00,0x08,0x15,0x02,0x00,0x00,0x00}, // '~'
};

struct Vertex {
    float x, y;
    float u, v;
    float r, g, b, a;
    float mode; // 0.0 = solid quad, 1.0 = font/texture sample
};

struct DrawBatch {
    UINT start_vertex = 0;
    UINT vertex_count = 0;
    UINT srv_slot = 0; // 0 = font atlas, 1..16 = zone textures
};

static const char* kShaderSrc = R"(
Texture2D g_tex : register(t0);
SamplerState g_samp : register(s0);

struct VSIn {
    float2 pos : POSITION;
    float2 uv  : TEXCOORD0;
    float4 col : COLOR0;
    float mode : TEXCOORD1;
};

struct PSIn {
    float4 pos : SV_POSITION;
    float2 uv  : TEXCOORD0;
    float4 col : COLOR0;
    float mode : TEXCOORD1;
};

PSIn VSMain(VSIn input) {
    PSIn o;
    o.pos = float4(input.pos.x, input.pos.y, 0.0f, 1.0f);
    o.uv = input.uv;
    o.col = input.col;
    o.mode = input.mode;
    return o;
}

float4 PSMain(PSIn input) : SV_TARGET {
    if (input.mode > 0.5f) {
        float4 t = g_tex.Sample(g_samp, input.uv);
        return t * input.col;
    }
    return input.col;
}
)";

struct SandboxState {
    bool running = true;
    bool auto_orbit = true;
    int active_zone = 0;
    int stress_level = 0; // 0=2x (100 MiB), 1=3.5x (56 MiB), 2=Relaxed (260 MiB)
    bool tiled_expanded = false;
    bool trigger_dirty_burst = false;
    bool trigger_export = false;
    std::string status_banner = "External Attach OK | Auto-Orbit Streaming Active";
    std::uint64_t banner_expire_frame = 240;
    int click_x = -1;
    int click_y = -1;
};

SandboxState g_state;

LRESULT CALLBACK wnd_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    switch (msg) {
        case WM_DESTROY:
        case WM_CLOSE:
            g_state.running = false;
            PostQuitMessage(0);
            return 0;
        case WM_LBUTTONDOWN:
            g_state.click_x = static_cast<int>(static_cast<short>(LOWORD(lp)));
            g_state.click_y = static_cast<int>(static_cast<short>(HIWORD(lp)));
            return 0;
        case WM_KEYDOWN:
            switch (wp) {
                case VK_ESCAPE:
                    g_state.running = false;
                    PostQuitMessage(0);
                    return 0;
                case VK_SPACE:
                    g_state.auto_orbit = !g_state.auto_orbit;
                    g_state.status_banner = g_state.auto_orbit ? "Auto-Orbit Camera: ON" : "Auto-Orbit Camera: MANUAL (WASD/Arrows/Click)";
                    g_state.banner_expire_frame = 0;
                    return 0;
                case 'W':
                case VK_UP:
                    g_state.auto_orbit = false;
                    g_state.active_zone = (g_state.active_zone + 12) % 16;
                    return 0;
                case 'S':
                    if (GetKeyState(VK_SHIFT) < 0) {
                        g_state.auto_orbit = false;
                        g_state.active_zone = (g_state.active_zone + 4) % 16;
                    } else {
                        g_state.stress_level = (g_state.stress_level + 1) % 3;
                        g_state.status_banner =
                            (g_state.stress_level == 0) ? "Stress Mode: 2x Oversubscription (100 MiB Soft VRAM Cap)" :
                            (g_state.stress_level == 1) ? "Stress Mode: 3.5x EXTREME Oversubscription (56 MiB Soft Cap)" :
                                                          "Stress Mode: Relaxed (260 MiB Soft VRAM Cap)";
                        g_state.banner_expire_frame = 0;
                    }
                    return 0;
                case VK_DOWN:
                    g_state.auto_orbit = false;
                    g_state.active_zone = (g_state.active_zone + 4) % 16;
                    return 0;
                case 'A':
                case VK_LEFT:
                    g_state.auto_orbit = false;
                    g_state.active_zone = (g_state.active_zone / 4) * 4 + ((g_state.active_zone + 3) % 4);
                    return 0;
                case 'D':
                    if (GetKeyState(VK_SHIFT) < 0) {
                        g_state.auto_orbit = false;
                        g_state.active_zone = (g_state.active_zone / 4) * 4 + ((g_state.active_zone + 1) % 4);
                    } else {
                        g_state.trigger_dirty_burst = true;
                    }
                    return 0;
                case VK_RIGHT:
                    g_state.auto_orbit = false;
                    g_state.active_zone = (g_state.active_zone / 4) * 4 + ((g_state.active_zone + 1) % 4);
                    return 0;
                case 'T':
                    g_state.tiled_expanded = !g_state.tiled_expanded;
                    return 0;
                case 'E':
                    g_state.trigger_export = true;
                    return 0;
                default:
                    break;
            }
            break;
        default:
            break;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}

std::vector<std::uint8_t> make_zone_texture(std::size_t zone_idx) {
    std::vector<std::uint8_t> px(static_cast<std::size_t>(kTexSize) * kTexSize * 4ULL);
    const float hue = static_cast<float>(zone_idx) / static_cast<float>(kZoneCount);
    const float br = 0.25f + 0.55f * (0.5f + 0.5f * std::sin(hue * 6.28318f));
    const float bg = 0.25f + 0.55f * (0.5f + 0.5f * std::sin(hue * 6.28318f + 2.094f));
    const float bb = 0.30f + 0.55f * (0.5f + 0.5f * std::sin(hue * 6.28318f + 4.188f));

    for (std::uint32_t y = 0; y < kTexSize; ++y) {
        for (std::uint32_t x = 0; x < kTexSize; ++x) {
            const float nx = static_cast<float>(x) / static_cast<float>(kTexSize);
            const float ny = static_cast<float>(y) / static_cast<float>(kTexSize);
            const float wave = 0.5f + 0.5f * std::sin((nx * 10.0f + ny * 6.0f) + static_cast<float>(zone_idx));
            const float rings = 0.5f + 0.5f * std::cos(std::hypot(nx - 0.5f, ny - 0.5f) * 26.0f);
            const bool grid = (x % 32 == 0) || (y % 32 == 0);
            const float mult = (0.55f + 0.30f * wave + 0.15f * rings) * (grid ? 1.35f : 1.0f);

            const std::size_t off = (static_cast<std::size_t>(y) * kTexSize + x) * 4ULL;
            px[off + 0] = static_cast<std::uint8_t>(std::clamp(br * mult * 255.0f, 0.0f, 255.0f));
            px[off + 1] = static_cast<std::uint8_t>(std::clamp(bg * mult * 255.0f, 0.0f, 255.0f));
            px[off + 2] = static_cast<std::uint8_t>(std::clamp(bb * mult * 255.0f, 0.0f, 255.0f));
            px[off + 3] = 255;
        }
    }
    return px;
}

std::vector<std::uint8_t> build_font_atlas_rgba(std::uint32_t& out_w, std::uint32_t& out_h) {
    // 16 cols x 6 rows of 8x8 cells = 128 x 48 RGBA8
    out_w = 128;
    out_h = 48;
    std::vector<std::uint8_t> atlas(static_cast<std::size_t>(out_w) * out_h * 4ULL, 0);
    for (int ch = 0; ch < 95; ++ch) {
        const int cx = (ch % 16) * 8;
        const int cy = (ch / 16) * 8;
        for (int row = 0; row < 7; ++row) {
            const std::uint8_t bits = kFont5x7[ch][row];
            for (int col = 0; col < 5; ++col) {
                if ((bits & (1u << (4 - col))) != 0) {
                    const std::size_t off = (static_cast<std::size_t>(cy + row) * out_w + static_cast<std::size_t>(cx + col)) * 4ULL;
                    atlas[off + 0] = 255;
                    atlas[off + 1] = 255;
                    atlas[off + 2] = 255;
                    atlas[off + 3] = 255;
                }
            }
        }
    }
    return atlas;
}

class UiCanvas {
public:
    void reset(float screen_w, float screen_h) {
        w_ = screen_w;
        h_ = screen_h;
        verts_.clear();
        batches_.clear();
    }

    void rect(float x, float y, float rw, float rh, float r, float g, float b, float a = 1.0f) {
        push_quad(x, y, rw, rh, 0.0f, 0.0f, 0.0f, 0.0f, r, g, b, a, 0.0f, 0);
    }

    void rect_outline(float x, float y, float rw, float rh, float t, float r, float g, float b, float a = 1.0f) {
        rect(x, y, rw, t, r, g, b, a);
        rect(x, y + rh - t, rw, t, r, g, b, a);
        rect(x, y, t, rh, r, g, b, a);
        rect(x + rw - t, y, t, rh, r, g, b, a);
    }

    void textured_rect(float x, float y, float rw, float rh, UINT srv_slot, float tint = 1.0f) {
        push_quad(x, y, rw, rh, 0.0f, 0.0f, 1.0f, 1.0f, tint, tint, tint, 1.0f, 1.0f, srv_slot);
    }

    void text(float x, float y, float scale, const std::string& s, float r, float g, float b, float a = 1.0f) {
        float cx = x;
        const float cell_u = 8.0f / 128.0f;
        const float cell_v = 8.0f / 48.0f;
        const float gw = 5.0f / 128.0f;
        const float gh = 7.0f / 48.0f;
        for (char c : s) {
            if (c < 32 || c > 126) c = ' ';
            const int idx = static_cast<int>(c) - 32;
            const float u0 = static_cast<float>(idx % 16) * cell_u;
            const float v0 = static_cast<float>(idx / 16) * cell_v;
            push_quad(cx, y, 5.0f * scale, 7.0f * scale, u0, v0, u0 + gw, v0 + gh, r, g, b, a, 1.0f, 0);
            cx += 6.0f * scale;
        }
    }

    const std::vector<Vertex>& vertices() const noexcept { return verts_; }
    const std::vector<DrawBatch>& batches() const noexcept { return batches_; }

private:
    float to_ndc_x(float px) const noexcept { return (px / w_) * 2.0f - 1.0f; }
    float to_ndc_y(float py) const noexcept { return 1.0f - (py / h_) * 2.0f; }

    void push_quad(
        float x, float y, float rw, float rh,
        float u0, float v0, float u1, float v1,
        float r, float g, float b, float a,
        float mode, UINT srv_slot) {
        if (verts_.size() + 6 > kMaxQuadsPerFrame * 6ULL) return;
        const float x0 = to_ndc_x(x);
        const float y0 = to_ndc_y(y);
        const float x1 = to_ndc_x(x + rw);
        const float y1 = to_ndc_y(y + rh);

        const UINT start = static_cast<UINT>(verts_.size());
        verts_.push_back({x0, y0, u0, v0, r, g, b, a, mode});
        verts_.push_back({x1, y0, u1, v0, r, g, b, a, mode});
        verts_.push_back({x1, y1, u1, v1, r, g, b, a, mode});
        verts_.push_back({x0, y0, u0, v0, r, g, b, a, mode});
        verts_.push_back({x1, y1, u1, v1, r, g, b, a, mode});
        verts_.push_back({x0, y1, u0, v1, r, g, b, a, mode});

        if (!batches_.empty() && batches_.back().srv_slot == srv_slot) {
            batches_.back().vertex_count += 6;
        } else {
            batches_.push_back({start, 6, srv_slot});
        }
    }

    float w_ = static_cast<float>(kWinWidth);
    float h_ = static_cast<float>(kWinHeight);
    std::vector<Vertex> verts_;
    std::vector<DrawBatch> batches_;
};

std::string fmt_mib(std::uint64_t bytes) {
    std::ostringstream oss;
    oss << std::fixed << std::setprecision(1) << (static_cast<double>(bytes) / static_cast<double>(kMiB)) << " MiB";
    return oss.str();
}

} // namespace

int main(int argc, char** argv) {
    std::uint64_t smoke_frames = 0;
    for (int i = 1; i < argc; ++i) {
        std::string arg = argv[i];
        if (arg.rfind("--smoke=", 0) == 0) {
            smoke_frames = static_cast<std::uint64_t>(std::strtoull(arg.c_str() + 8, nullptr, 10));
        }
    }

    // 1. Register & Create Win32 Window
    WNDCLASSEXW wc{};
    wc.cbSize = sizeof(wc);
    wc.style = CS_HREDRAW | CS_VREDRAW;
    wc.lpfnWndProc = wnd_proc;
    wc.hInstance = GetModuleHandleW(nullptr);
    wc.hCursor = LoadCursorW(nullptr, IDC_ARROW);
    wc.lpszClassName = L"XumaSandboxWindow";
    RegisterClassExW(&wc);

    RECT wr{0, 0, static_cast<LONG>(kWinWidth), static_cast<LONG>(kWinHeight)};
    AdjustWindowRect(&wr, WS_OVERLAPPEDWINDOW, FALSE);
    HWND hwnd = CreateWindowExW(
        0,
        wc.lpszClassName,
        L"XUMA Live DirectX 12 Sandbox - External Attach Streaming Engine",
        WS_OVERLAPPEDWINDOW,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        wr.right - wr.left,
        wr.bottom - wr.top,
        nullptr,
        nullptr,
        wc.hInstance,
        nullptr);
    if (!hwnd) {
        std::cerr << "[ERROR] CreateWindowExW failed.\n";
        return 1;
    }
    if (smoke_frames == 0) {
        ShowWindow(hwnd, SW_SHOW);
    }

    // 2. Host Engine DirectX 12 Device + Direct Queue + SwapChain (XUMA attaches externally!)
    ComPtr<IDXGIFactory6> factory;
    if (FAILED(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory)))) return 1;

    ComPtr<IDXGIAdapter1> adapter;
    if (FAILED(factory->EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, IID_PPV_ARGS(&adapter)))) return 1;

    ComPtr<ID3D12Device> device;
    if (FAILED(D3D12CreateDevice(adapter.Get(), D3D_FEATURE_LEVEL_12_0, IID_PPV_ARGS(&device)))) return 1;

    D3D12_COMMAND_QUEUE_DESC qd{};
    qd.Type = D3D12_COMMAND_LIST_TYPE_DIRECT;
    ComPtr<ID3D12CommandQueue> direct_queue;
    if (FAILED(device->CreateCommandQueue(&qd, IID_PPV_ARGS(&direct_queue)))) return 1;

    DXGI_SWAP_CHAIN_DESC1 scd{};
    scd.Width = kWinWidth;
    scd.Height = kWinHeight;
    scd.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    scd.SampleDesc.Count = 1;
    scd.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    scd.BufferCount = kBackBufferCount;
    scd.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;

    ComPtr<IDXGISwapChain1> sc1;
    if (FAILED(factory->CreateSwapChainForHwnd(direct_queue.Get(), hwnd, &scd, nullptr, nullptr, &sc1))) return 1;
    factory->MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER);

    ComPtr<IDXGISwapChain3> swapchain;
    if (FAILED(sc1.As(&swapchain))) return 1;

    // RTV Descriptor Heap
    D3D12_DESCRIPTOR_HEAP_DESC rtv_hd{};
    rtv_hd.NumDescriptors = kBackBufferCount;
    rtv_hd.Type = D3D12_DESCRIPTOR_HEAP_TYPE_RTV;
    ComPtr<ID3D12DescriptorHeap> rtv_heap;
    if (FAILED(device->CreateDescriptorHeap(&rtv_hd, IID_PPV_ARGS(&rtv_heap)))) return 1;
    const UINT rtv_inc = device->GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV);

    std::array<ComPtr<ID3D12Resource>, kBackBufferCount> back_buffers;
    for (UINT i = 0; i < kBackBufferCount; ++i) {
        if (FAILED(swapchain->GetBuffer(i, IID_PPV_ARGS(&back_buffers[i])))) return 1;
        D3D12_CPU_DESCRIPTOR_HANDLE h = rtv_heap->GetCPUDescriptorHandleForHeapStart();
        h.ptr += static_cast<SIZE_T>(i) * rtv_inc;
        device->CreateRenderTargetView(back_buffers[i].Get(), nullptr, h);
    }

    // Shader-visible SRV Heap: per back-buffer slice of (1 font + 16 zone textures) = 17 descriptors * 3 frames
    constexpr UINT kDescriptorsPerFrame = 1 + static_cast<UINT>(kZoneCount);
    D3D12_DESCRIPTOR_HEAP_DESC srv_hd{};
    srv_hd.NumDescriptors = kDescriptorsPerFrame * kBackBufferCount;
    srv_hd.Type = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
    srv_hd.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
    ComPtr<ID3D12DescriptorHeap> srv_heap;
    if (FAILED(device->CreateDescriptorHeap(&srv_hd, IID_PPV_ARGS(&srv_heap)))) return 1;
    const UINT srv_inc = device->GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);

    // 3. Attach XUMA non-destructively to our Host Engine Device & Direct Queue!
    xuma::XumaContext xuma_ctx;
    xuma::ContextConfig xcfg{};
    xcfg.external_d3d12_device = device.Get();
    xcfg.external_dxgi_adapter = adapter.Get();
    xcfg.external_direct_queue = direct_queue.Get();
    xcfg.request_vram_reservation = true;
    xcfg.reservation_fraction = 0.5;
    xcfg.enable_profiler = true;
    if (xuma_ctx.initialize(xcfg) != xuma::Status::Ok) {
        std::cerr << "[ERROR] XUMA External Attach failed.\n";
        return 1;
    }

    // 4. Root Signature & PSO for textured/solid 2D UI + streamed zone quads
    D3D12_DESCRIPTOR_RANGE srv_range{};
    srv_range.RangeType = D3D12_DESCRIPTOR_RANGE_TYPE_SRV;
    srv_range.NumDescriptors = 1;
    srv_range.BaseShaderRegister = 0;

    D3D12_ROOT_PARAMETER root_param{};
    root_param.ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
    root_param.DescriptorTable.NumDescriptorRanges = 1;
    root_param.DescriptorTable.pDescriptorRanges = &srv_range;
    root_param.ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;

    D3D12_STATIC_SAMPLER_DESC sampler{};
    sampler.Filter = D3D12_FILTER_MIN_MAG_MIP_POINT;
    sampler.AddressU = D3D12_TEXTURE_ADDRESS_MODE_CLAMP;
    sampler.AddressV = D3D12_TEXTURE_ADDRESS_MODE_CLAMP;
    sampler.AddressW = D3D12_TEXTURE_ADDRESS_MODE_CLAMP;
    sampler.ComparisonFunc = D3D12_COMPARISON_FUNC_NEVER;
    sampler.ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;

    D3D12_ROOT_SIGNATURE_DESC rsd{};
    rsd.NumParameters = 1;
    rsd.pParameters = &root_param;
    rsd.NumStaticSamplers = 1;
    rsd.pStaticSamplers = &sampler;
    rsd.Flags = D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT;

    ComPtr<ID3DBlob> sig_blob, err_blob, vs_blob, ps_blob;
    if (FAILED(D3D12SerializeRootSignature(&rsd, D3D_ROOT_SIGNATURE_VERSION_1, &sig_blob, &err_blob))) return 1;
    ComPtr<ID3D12RootSignature> root_sig;
    if (FAILED(device->CreateRootSignature(0, sig_blob->GetBufferPointer(), sig_blob->GetBufferSize(), IID_PPV_ARGS(&root_sig)))) return 1;

    if (FAILED(D3DCompile(kShaderSrc, std::strlen(kShaderSrc), nullptr, nullptr, nullptr, "VSMain", "vs_5_0", 0, 0, &vs_blob, &err_blob))) return 1;
    if (FAILED(D3DCompile(kShaderSrc, std::strlen(kShaderSrc), nullptr, nullptr, nullptr, "PSMain", "ps_5_0", 0, 0, &ps_blob, &err_blob))) return 1;

    D3D12_INPUT_ELEMENT_DESC layout[] = {
        {"POSITION", 0, DXGI_FORMAT_R32G32_FLOAT, 0, 0, D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA, 0},
        {"TEXCOORD", 0, DXGI_FORMAT_R32G32_FLOAT, 0, 8, D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA, 0},
        {"COLOR", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, 16, D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA, 0},
        {"TEXCOORD", 1, DXGI_FORMAT_R32_FLOAT, 0, 32, D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA, 0},
    };

    D3D12_GRAPHICS_PIPELINE_STATE_DESC pso_desc{};
    pso_desc.pRootSignature = root_sig.Get();
    pso_desc.VS = {vs_blob->GetBufferPointer(), vs_blob->GetBufferSize()};
    pso_desc.PS = {ps_blob->GetBufferPointer(), ps_blob->GetBufferSize()};
    pso_desc.InputLayout = {layout, static_cast<UINT>(std::size(layout))};
    pso_desc.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
    pso_desc.NumRenderTargets = 1;
    pso_desc.RTVFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
    pso_desc.SampleDesc.Count = 1;
    pso_desc.SampleMask = UINT_MAX;
    pso_desc.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID;
    pso_desc.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
    pso_desc.BlendState.RenderTarget[0].BlendEnable = TRUE;
    pso_desc.BlendState.RenderTarget[0].SrcBlend = D3D12_BLEND_SRC_ALPHA;
    pso_desc.BlendState.RenderTarget[0].DestBlend = D3D12_BLEND_INV_SRC_ALPHA;
    pso_desc.BlendState.RenderTarget[0].BlendOp = D3D12_BLEND_OP_ADD;
    pso_desc.BlendState.RenderTarget[0].SrcBlendAlpha = D3D12_BLEND_ONE;
    pso_desc.BlendState.RenderTarget[0].DestBlendAlpha = D3D12_BLEND_INV_SRC_ALPHA;
    pso_desc.BlendState.RenderTarget[0].BlendOpAlpha = D3D12_BLEND_OP_ADD;
    pso_desc.BlendState.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL;

    ComPtr<ID3D12PipelineState> pso;
    if (FAILED(device->CreateGraphicsPipelineState(&pso_desc, IID_PPV_ARGS(&pso)))) return 1;

    // Per-frame Command Allocators + Vertex Upload Buffers
    std::array<ComPtr<ID3D12CommandAllocator>, kBackBufferCount> allocs;
    std::array<ComPtr<ID3D12Resource>, kBackBufferCount> vbs;
    std::array<Vertex*, kBackBufferCount> vb_ptrs{};
    std::array<xuma::FencePoint, kBackBufferCount> frame_fences{};

    const UINT64 vb_bytes = kMaxQuadsPerFrame * 6ULL * sizeof(Vertex);
    D3D12_HEAP_PROPERTIES up_hp{};
    up_hp.Type = D3D12_HEAP_TYPE_UPLOAD;
    D3D12_RESOURCE_DESC vb_rd{};
    vb_rd.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    vb_rd.Width = vb_bytes;
    vb_rd.Height = 1;
    vb_rd.DepthOrArraySize = 1;
    vb_rd.MipLevels = 1;
    vb_rd.SampleDesc.Count = 1;
    vb_rd.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;

    for (UINT i = 0; i < kBackBufferCount; ++i) {
        if (FAILED(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT, IID_PPV_ARGS(&allocs[i])))) return 1;
        if (FAILED(device->CreateCommittedResource(&up_hp, D3D12_HEAP_FLAG_NONE, &vb_rd, D3D12_RESOURCE_STATE_GENERIC_READ, nullptr, IID_PPV_ARGS(&vbs[i])))) return 1;
        D3D12_RANGE z{0, 0};
        void* p = nullptr;
        if (FAILED(vbs[i]->Map(0, &z, &p))) return 1;
        vb_ptrs[i] = static_cast<Vertex*>(p);
    }

    ComPtr<ID3D12GraphicsCommandList> cmd;
    if (FAILED(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, allocs[0].Get(), pso.Get(), IID_PPV_ARGS(&cmd)))) return 1;
    cmd->Close();

    // 5. Create XUMA-Managed Assets: Pinned Font Texture + 16 World Zones (Texture2D + 12 MiB Buffer) + 64 MiB Tiled Virtual Pool
    auto& rm = xuma_ctx.resource_manager();
    std::uint32_t font_w = 0, font_h = 0;
    const auto font_pixels = build_font_atlas_rgba(font_w, font_h);
    xuma::Texture2DDesc font_desc{};
    font_desc.debug_name = "XumaHudFontAtlas";
    font_desc.width = font_w;
    font_desc.height = font_h;
    font_desc.mip_levels = 1;
    font_desc.priority = xuma::ResourcePriority::Pinned;
    font_desc.preserve_on_evict = false;
    xuma::ResourceHandle font_tex = xuma::kInvalidResource;
    if (rm.create_texture_2d(font_desc, font_tex) != xuma::Status::Ok) return 1;
    if (rm.update_texture_2d(font_tex, 0, font_pixels.data(), static_cast<std::uint64_t>(font_w) * 4ULL) != xuma::Status::Ok) return 1;

    struct WorldZone {
        xuma::ResourceHandle tex = xuma::kInvalidResource;
        xuma::ResourceHandle payload_buf = xuma::kInvalidResource;
        std::uint64_t promoted_flash_frame = 0;
        xuma::ResourceResidencyState prev_state = xuma::ResourceResidencyState::ResidentVram;
    };
    std::array<WorldZone, kZoneCount> zones{};
    std::vector<std::uint8_t> init_payload(static_cast<std::size_t>(kZonePayloadBytes));
    for (std::size_t i = 0; i < kZoneCount; ++i) {
        xuma::Texture2DDesc td{};
        td.debug_name = "ZoneTex_" + std::to_string(i);
        td.width = kTexSize;
        td.height = kTexSize;
        td.mip_levels = 1;
        td.priority = (i < 4) ? xuma::ResourcePriority::High : xuma::ResourcePriority::Low;
        td.preserve_on_evict = true;
        if (rm.create_texture_2d(td, zones[i].tex) != xuma::Status::Ok) return 1;
        auto px = make_zone_texture(i);
        if (rm.update_texture_2d(zones[i].tex, 0, px.data(), static_cast<std::uint64_t>(kTexSize) * 4ULL) != xuma::Status::Ok) return 1;

        xuma::BufferDesc bd{};
        bd.debug_name = "ZoneGeoBuf_" + std::to_string(i);
        bd.size_bytes = kZonePayloadBytes;
        bd.priority = (i < 4) ? xuma::ResourcePriority::High : xuma::ResourcePriority::Low;
        bd.preserve_on_evict = true;
        if (rm.create_buffer(bd, zones[i].payload_buf) != xuma::Status::Ok) return 1;
        std::memset(init_payload.data(), static_cast<int>(0x20 + i), init_payload.size());
        if (rm.update_buffer_data(zones[i].payload_buf, init_payload.data(), kZonePayloadBytes) != xuma::Status::Ok) return 1;
    }

    // 64 MiB Virtual Tiled Pool (starts with 4 MiB mapped in physical VRAM)
    xuma::ResourceHandle tiled_h = xuma::kInvalidResource;
    bool prev_tiled_expanded = false;
    if (xuma_ctx.capabilities().tiled_resources_tier >= 1) {
        xuma::TiledBufferDesc tbd{};
        tbd.debug_name = "SandboxTiled64M";
        tbd.virtual_size_bytes = 64ULL * kMiB;
        if (rm.create_tiled_buffer(tbd, tiled_h) == xuma::Status::Ok) {
            (void)rm.map_tiles(tiled_h, 0, 64); // 4 MiB mapped
        }
    }

    // Ensure initial uploads completed before first frame
    (void)xuma_ctx.sync_manager().wait_idle(5000);

    // 6. Live Main Render Loop
    UiCanvas canvas;
    std::deque<float> vram_hist;
    std::deque<float> cold_hist;
    std::deque<float> ms_hist;
    auto prev_time = std::chrono::steady_clock::now();
    double smooth_fps = 60.0;
    std::uint64_t rendered_frames = 0;

    while (g_state.running) {
        MSG msg{};
        while (PeekMessageW(&msg, nullptr, 0, 0, PM_REMOVE)) {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
            if (msg.message == WM_QUIT) {
                g_state.running = false;
            }
        }
        if (!g_state.running) break;

        const auto now = std::chrono::steady_clock::now();
        const double dt_ms = static_cast<double>(std::chrono::duration_cast<std::chrono::microseconds>(now - prev_time).count()) / 1000.0;
        prev_time = now;
        if (dt_ms > 0.01) {
            smooth_fps = smooth_fps * 0.92 + (1000.0 / dt_ms) * 0.08;
        }

        xuma::MemoryTelemetrySnapshot tele{};
        if (xuma_ctx.begin_frame(tele) != xuma::Status::Ok) {
            break;
        }
        const std::uint64_t f = xuma_ctx.current_frame();

        // Handle mouse click on 4x4 grid (left viewport: x in [28..748], y in [78..686])
        if (g_state.click_x >= 28 && g_state.click_x < 748 && g_state.click_y >= 78 && g_state.click_y < 686) {
            const int col = (g_state.click_x - 28) / 180;
            const int row = (g_state.click_y - 78) / 152;
            if (col >= 0 && col < 4 && row >= 0 && row < 4) {
                g_state.auto_orbit = false;
                g_state.active_zone = row * 4 + col;
                g_state.status_banner = "Camera Focused Zone #" + std::to_string(g_state.active_zone) + " (Async Prefetch Neighbors)";
                g_state.banner_expire_frame = f + 120;
            }
            g_state.click_x = g_state.click_y = -1;
        }

        // Auto-Orbit smoothly visits all 16 zones
        if (g_state.auto_orbit && (f % 35 == 0)) {
            g_state.active_zone = (g_state.active_zone + 1) % static_cast<int>(kZoneCount);
        }

        // Handle Dirty-Chunk stress burst ([D])
        if (g_state.trigger_dirty_burst || (smoke_frames > 0 && f == 60)) {
            g_state.trigger_dirty_burst = false;
            const std::size_t zi = static_cast<std::size_t>(g_state.active_zone);
            (void)rm.ensure_resident(zones[zi].payload_buf, f);
            std::memset(init_payload.data(), static_cast<int>(0x20 + zi), init_payload.size());
            xuma::DirtyUploadResult r_dup{};
            (void)rm.update_buffer_data(zones[zi].payload_buf, init_payload.data(), kZonePayloadBytes, &r_dup);
            for (std::size_t k = 2048; k < 2048 + 256; ++k) init_payload[k] ^= 0xAAu;
            xuma::DirtyUploadResult r_patch{};
            (void)rm.update_buffer_data(zones[zi].payload_buf, init_payload.data(), kZonePayloadBytes, &r_patch);
            for (std::size_t k = 2048; k < 2048 + 256; ++k) init_payload[k] ^= 0xAAu;
            (void)rm.update_buffer_data(zones[zi].payload_buf, init_payload.data(), kZonePayloadBytes, nullptr);
            g_state.status_banner = "64B Diff Burst: Identical=0B sent, Patch=" + std::to_string(r_patch.bytes_uploaded) + "B (Saved " + fmt_mib(r_dup.bytes_skipped + r_patch.bytes_skipped) + ")";
            g_state.banner_expire_frame = f + 180;
        }

        // Handle 64 KiB Tiled Virtual Pool expand/shrink ([T])
        if (tiled_h != xuma::kInvalidResource && (g_state.tiled_expanded != prev_tiled_expanded)) {
            prev_tiled_expanded = g_state.tiled_expanded;
            if (g_state.tiled_expanded) {
                (void)rm.map_tiles(tiled_h, 64, 192); // Expand 4 MiB -> 16 MiB mapped
                g_state.status_banner = "64 KiB Tiled Pool Expanded: 16.0 MiB mapped / 64.0 MiB virtual";
            } else {
                (void)rm.unmap_tiles(tiled_h, 64, 192); // Shrink back to 4 MiB mapped
                g_state.status_banner = "64 KiB Tiled Pool Trimmed: 4.0 MiB mapped / 64.0 MiB virtual";
            }
            g_state.banner_expire_frame = f + 150;
        }

        // Handle trace export ([E])
        if (g_state.trigger_export || (smoke_frames > 0 && f == smoke_frames)) {
            g_state.trigger_export = false;
            (void)xuma_ctx.profiler().export_json("C:\\Users\\Gibelli\\Desktop\\GTOMG\\xuma\\build\\xuma_sandbox_trace.json", xuma_ctx.capabilities());
            (void)xuma_ctx.profiler().export_csv("C:\\Users\\Gibelli\\Desktop\\GTOMG\\xuma\\build\\xuma_sandbox_trace.csv");
            (void)xuma_ctx.profiler().export_chrome_trace("C:\\Users\\Gibelli\\Desktop\\GTOMG\\xuma\\build\\xuma_sandbox_chrome.json");
            g_state.status_banner = "Exported Traces -> build\\xuma_sandbox_trace.{json,csv} & chrome.json";
            g_state.banner_expire_frame = f + 180;
        }

        // Update Zone Priorities & Trigger Background Async Prefetch for active + immediate neighbors!
        const int ar = g_state.active_zone / 4;
        const int ac = g_state.active_zone % 4;
        for (std::size_t i = 0; i < kZoneCount; ++i) {
            const int r = static_cast<int>(i) / 4;
            const int c = static_cast<int>(i) % 4;
            const int dist = std::abs(r - ar) + std::abs(c - ac);

            if (dist == 0) {
                (void)rm.set_priority(zones[i].tex, xuma::ResourcePriority::High);
                (void)rm.set_priority(zones[i].payload_buf, xuma::ResourcePriority::High);
                (void)rm.ensure_resident(zones[i].tex, f);
                (void)rm.prefetch_async(zones[i].payload_buf, f);
            } else if (dist == 1) {
                (void)rm.set_priority(zones[i].tex, xuma::ResourcePriority::Normal);
                (void)rm.set_priority(zones[i].payload_buf, xuma::ResourcePriority::Normal);
                (void)rm.prefetch_async(zones[i].tex, f);
                (void)rm.prefetch_async(zones[i].payload_buf, f);
            } else {
                (void)rm.set_priority(zones[i].tex, xuma::ResourcePriority::Evictable);
                (void)rm.set_priority(zones[i].payload_buf, xuma::ResourcePriority::Evictable);
            }

            const auto st = rm.residency_state(zones[i].payload_buf);
            if (zones[i].prev_state == xuma::ResourceResidencyState::EvictedToRam &&
                st == xuma::ResourceResidencyState::ResidentVram) {
                zones[i].promoted_flash_frame = f;
            }
            zones[i].prev_state = st;
        }

        const UINT bb_idx = swapchain->GetCurrentBackBufferIndex();
        if (frame_fences[bb_idx].value != 0) {
            (void)xuma_ctx.sync_manager().cpu_wait(frame_fences[bb_idx], 5000);
        }

        // Snapshot native D3D12 textures for this frame & bind into this backbuffer's SRV slice
        const UINT base_srv = bb_idx * kDescriptorsPerFrame;
        auto write_srv = [&](UINT slot, ID3D12Resource* res) {
            D3D12_CPU_DESCRIPTOR_HANDLE h = srv_heap->GetCPUDescriptorHandleForHeapStart();
            h.ptr += static_cast<SIZE_T>(base_srv + slot) * srv_inc;
            D3D12_SHADER_RESOURCE_VIEW_DESC sd{};
            sd.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
            sd.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2D;
            sd.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
            sd.Texture2D.MipLevels = 1;
            device->CreateShaderResourceView(res, &sd, h);
        };

        std::vector<ID3D12Resource*> bound_textures;
        bound_textures.reserve(kZoneCount + 1);
        ID3D12Resource* font_res = rm.native_resource(font_tex);
        if (font_res) {
            write_srv(0, font_res);
            bound_textures.push_back(font_res);
        }

        std::array<bool, kZoneCount> zone_tex_resident{};
        std::array<bool, kZoneCount> zone_buf_resident{};
        for (std::size_t i = 0; i < kZoneCount; ++i) {
            ID3D12Resource* tres = rm.native_resource(zones[i].tex);
            zone_tex_resident[i] = (tres != nullptr);
            zone_buf_resident[i] = (rm.residency_state(zones[i].payload_buf) == xuma::ResourceResidencyState::ResidentVram);
            if (tres) {
                write_srv(1u + static_cast<UINT>(i), tres);
                bound_textures.push_back(tres);
            }
        }

        // Build GPU UI & 4x4 World Grid
        const auto rstats = rm.stats();
        const auto tstats = xuma_ctx.transfer_manager().stats();
        const std::uint64_t soft_cap =
            (g_state.stress_level == 0) ? (100ULL * kMiB) :
            (g_state.stress_level == 1) ? (56ULL * kMiB) : (260ULL * kMiB);

        vram_hist.push_back(static_cast<float>(rstats.resident_vram_bytes) / static_cast<float>(kMiB));
        cold_hist.push_back(static_cast<float>(rstats.cold_ram_bytes) / static_cast<float>(kMiB));
        ms_hist.push_back(static_cast<float>(std::clamp(dt_ms, 0.1, 33.0)));
        if (vram_hist.size() > 120) vram_hist.pop_front();
        if (cold_hist.size() > 120) cold_hist.pop_front();
        if (ms_hist.size() > 120) ms_hist.pop_front();

        canvas.reset(static_cast<float>(kWinWidth), static_cast<float>(kWinHeight));

        // Top Bar
        canvas.rect(0, 0, 1280, 56, 0.06f, 0.08f, 0.11f, 1.0f);
        canvas.rect(0, 55, 1280, 2, 0.12f, 0.72f, 0.65f, 1.0f);
        canvas.text(24, 14, 2.2f, "XUMA LIVE DIRECTX 12 SANDBOX", 0.92f, 0.98f, 1.0f);
        canvas.text(24, 36, 1.3f, "EXTERNAL ATTACH: " + xuma_ctx.capabilities().name + " | TILED TIER " + std::to_string(xuma_ctx.capabilities().tiled_resources_tier), 0.58f, 0.85f, 0.82f);

        std::ostringstream fps_oss;
        fps_oss << std::fixed << std::setprecision(1) << smooth_fps << " FPS  (" << dt_ms << " ms)  FRAME #" << f;
        canvas.text(850, 18, 1.7f, fps_oss.str(), 0.25f, 0.95f, 0.65f);

        // Left Viewport: 4x4 World Streaming Grid
        canvas.rect(18, 66, 740, 636, 0.07f, 0.09f, 0.12f, 1.0f);
        canvas.rect_outline(18, 66, 740, 636, 1.5f, 0.16f, 0.22f, 0.28f, 1.0f);

        for (std::size_t i = 0; i < kZoneCount; ++i) {
            const int row = static_cast<int>(i) / 4;
            const int col = static_cast<int>(i) % 4;
            const float x = 30.0f + static_cast<float>(col) * 180.0f;
            const float y = 78.0f + static_cast<float>(row) * 152.0f;
            const float cw = 168.0f;
            const float ch = 140.0f;
            const bool is_active = (static_cast<int>(i) == g_state.active_zone);
            const bool just_promoted = (zones[i].promoted_flash_frame > 0 && f <= zones[i].promoted_flash_frame + 24);

            if (zone_tex_resident[i] && zone_buf_resident[i]) {
                canvas.textured_rect(x + 4, y + 4, cw - 8, ch - 34, 1u + static_cast<UINT>(i), is_active ? 1.0f : 0.80f);
            } else {
                // Evicted to Cold RAM card (zero VRAM allocated!)
                canvas.rect(x + 4, y + 4, cw - 8, ch - 34, 0.10f, 0.13f, 0.19f, 1.0f);
                for (int st = 0; st < 5; ++st) {
                    canvas.rect(x + 12, y + 16 + static_cast<float>(st) * 18.0f, cw - 24, 3, 0.18f, 0.26f, 0.38f, 0.7f);
                }
                canvas.text(x + 28, y + 46, 1.7f, "COLD RAM", 0.45f, 0.72f, 0.98f);
                canvas.text(x + 26, y + 66, 1.2f, "0 B IN VRAM", 0.55f, 0.65f, 0.78f);
            }

            // Label Footer
            canvas.rect(x + 4, y + ch - 28, cw - 8, 24, 0.05f, 0.07f, 0.10f, 0.95f);
            const std::string ztag = "Z" + std::to_string(i) + (is_active ? " [CAM]" : (zone_buf_resident[i] ? " [VRAM]" : " [RAM]"));
            if (is_active) {
                canvas.text(x + 10, y + ch - 21, 1.4f, ztag, 0.15f, 1.0f, 0.85f);
                canvas.rect_outline(x, y, cw, ch, 3.0f, 0.12f, 0.95f, 0.80f, 1.0f);
            } else if (just_promoted) {
                canvas.text(x + 10, y + ch - 21, 1.4f, "Z" + std::to_string(i) + " [PROMOTED]", 1.0f, 0.85f, 0.20f);
                canvas.rect_outline(x, y, cw, ch, 3.0f, 1.0f, 0.82f, 0.18f, 1.0f);
            } else if (zone_buf_resident[i]) {
                canvas.text(x + 10, y + ch - 21, 1.4f, ztag, 0.45f, 0.92f, 0.55f);
                canvas.rect_outline(x, y, cw, ch, 1.5f, 0.22f, 0.58f, 0.38f, 1.0f);
            } else {
                canvas.text(x + 10, y + ch - 21, 1.4f, ztag, 0.48f, 0.70f, 0.95f);
                canvas.rect_outline(x, y, cw, ch, 1.5f, 0.20f, 0.32f, 0.50f, 1.0f);
            }
        }

        // Right Dashboard Panel
        const float px = 776.0f;
        const float pw = 486.0f;
        canvas.rect(px, 66, pw, 636, 0.07f, 0.09f, 0.12f, 1.0f);
        canvas.rect_outline(px, 66, pw, 636, 1.5f, 0.16f, 0.22f, 0.28f, 1.0f);

        float cy = 82.0f;
        canvas.text(px + 16, cy, 1.8f, "UNIFIED MEMORY TELEMETRY", 0.92f, 0.96f, 1.0f);
        cy += 28.0f;

        auto draw_bar = [&](const std::string& label, const std::string& val, float ratio, float r, float g, float b) {
            canvas.text(px + 16, cy, 1.35f, label, 0.72f, 0.80f, 0.88f);
            canvas.text(px + 250, cy, 1.35f, val, 0.95f, 0.98f, 1.0f);
            cy += 16.0f;
            canvas.rect(px + 16, cy, pw - 32, 14, 0.12f, 0.15f, 0.20f, 1.0f);
            const float fill_w = std::clamp(ratio, 0.0f, 1.0f) * (pw - 32);
            canvas.rect(px + 16, cy, fill_w, 14, r, g, b, 1.0f);
            cy += 24.0f;
        };

        const float vram_ratio = static_cast<float>(rstats.resident_vram_bytes) / static_cast<float>(std::max<std::uint64_t>(soft_cap, 1));
        draw_bar("RESIDENT VRAM / CAP:", fmt_mib(rstats.resident_vram_bytes) + " / " + fmt_mib(soft_cap), vram_ratio,
                 vram_ratio > 0.95f ? 0.95f : 0.14f, vram_ratio > 0.95f ? 0.35f : 0.82f, vram_ratio > 0.95f ? 0.25f : 0.62f);

        const float cold_ratio = static_cast<float>(rstats.cold_ram_bytes) / static_cast<float>(std::max<std::uint64_t>(rstats.logical_bytes, 1));
        draw_bar("COLD RAM BACKING:", fmt_mib(rstats.cold_ram_bytes) + " (" + std::to_string(rstats.evicted_ram_count) + " res)", cold_ratio, 0.25f, 0.58f, 0.95f);

        const float tiled_ratio = static_cast<float>(rstats.tiled_mapped_vram_bytes) / static_cast<float>(std::max<std::uint64_t>(rstats.tiled_virtual_bytes, 1));
        draw_bar("64K TILED POOL:", fmt_mib(rstats.tiled_mapped_vram_bytes) + " / " + fmt_mib(rstats.tiled_virtual_bytes), tiled_ratio, 0.88f, 0.62f, 0.18f);

        const float dxgi_ratio = static_cast<float>(tele.vram_local.usage_ratio());
        draw_bar("DXGI GPU BUDGET:", fmt_mib(tele.vram_local.current_usage_bytes) + " / " + fmt_mib(tele.vram_local.budget_bytes), dxgi_ratio, 0.65f, 0.45f, 0.95f);

        // Numeric Counters
        cy += 6.0f;
        canvas.rect(px + 16, cy, pw - 32, 92, 0.05f, 0.07f, 0.10f, 1.0f);
        canvas.text(px + 26, cy + 10, 1.35f, "LOGICAL ASSETS : " + fmt_mib(rstats.logical_bytes), 0.85f, 0.92f, 0.98f);
        canvas.text(px + 26, cy + 28, 1.35f, "DEMOTES / PROM : " + std::to_string(rstats.total_demotions) + " demoted / " + std::to_string(rstats.total_promotions) + " promoted", 0.95f, 0.82f, 0.32f);
        canvas.text(px + 26, cy + 46, 1.35f, "PCIE SENT      : " + fmt_mib(tstats.total_bytes_uploaded), 0.72f, 0.84f, 0.95f);
        canvas.text(px + 26, cy + 64, 1.35f, "64B DIFF SAVED : " + fmt_mib(tstats.total_bytes_skipped_by_diff), 0.25f, 0.96f, 0.62f);
        cy += 104.0f;

        // Live 120-Frame VRAM vs Cold RAM Sparkline Chart
        canvas.text(px + 16, cy, 1.35f, "LIVE STREAMING HISTORY (GREEN=VRAM  BLUE=COLD RAM)", 0.75f, 0.82f, 0.90f);
        cy += 18.0f;
        const float gx = px + 16, gy = cy, gw = pw - 32, gh = 96.0f;
        canvas.rect(gx, gy, gw, gh, 0.04f, 0.06f, 0.08f, 1.0f);
        canvas.rect_outline(gx, gy, gw, gh, 1.0f, 0.18f, 0.24f, 0.30f, 1.0f);
        const float max_mib = 260.0f;
        const float cap_y = gy + gh - std::clamp(static_cast<float>(soft_cap) / static_cast<float>(kMiB) / max_mib, 0.0f, 1.0f) * gh;
        canvas.rect(gx, cap_y, gw, 1.5f, 0.95f, 0.35f, 0.30f, 0.85f); // Soft cap line

        const float bar_w = gw / 120.0f;
        for (std::size_t k = 0; k < vram_hist.size(); ++k) {
            const float bx = gx + static_cast<float>(k) * bar_w;
            const float vh = std::clamp(vram_hist[k] / max_mib, 0.0f, 1.0f) * (gh - 4.0f);
            const float ch_h = std::clamp(cold_hist[k] / max_mib, 0.0f, 1.0f) * (gh - 4.0f);
            canvas.rect(bx, gy + gh - vh, std::max(1.5f, bar_w - 0.5f), vh, 0.16f, 0.82f, 0.62f, 0.75f);
            canvas.rect(bx, gy + gh - ch_h, std::max(1.5f, bar_w - 0.5f), 2.5f, 0.32f, 0.65f, 1.0f, 0.95f);
        }
        cy += gh + 16.0f;

        // Controls Panel
        canvas.rect(px + 16, cy, pw - 32, 118, 0.05f, 0.07f, 0.10f, 1.0f);
        canvas.text(px + 26, cy + 10, 1.4f, "CONTROLS", 0.18f, 0.92f, 0.80f);
        canvas.text(px + 26, cy + 28, 1.25f, "[CLICK / ARROWS] Focus Zone (Async Prefetch)", 0.80f, 0.86f, 0.92f);
        canvas.text(px + 26, cy + 44, 1.25f, "[SPACE]          Toggle Auto-Orbit Tour", 0.80f, 0.86f, 0.92f);
        canvas.text(px + 26, cy + 60, 1.25f, "[S]              Cycle Stress (2x / 3.5x / Relaxed)", 0.80f, 0.86f, 0.92f);
        canvas.text(px + 26, cy + 76, 1.25f, "[D] / [T]        64B Diff Burst / Toggle 64K Tiles", 0.80f, 0.86f, 0.92f);
        canvas.text(px + 26, cy + 92, 1.25f, "[E] / [ESC]      Export JSON+CSV+ChromeTrace / Quit", 0.80f, 0.86f, 0.92f);

        // Status Banner Footer
        canvas.rect(px + 16, 666, pw - 32, 26, 0.09f, 0.14f, 0.18f, 1.0f);
        canvas.text(px + 24, 674, 1.2f, g_state.status_banner, 0.95f, 0.92f, 0.45f);

        // Upload vertex stream to this frame's upload buffer
        const auto& verts = canvas.vertices();
        if (!verts.empty()) {
            std::memcpy(vb_ptrs[bb_idx], verts.data(), verts.size() * sizeof(Vertex));
        }

        // Record Direct Command List
        allocs[bb_idx]->Reset();
        cmd->Reset(allocs[bb_idx].Get(), pso.Get());

        // Transition Backbuffer PRESENT -> RENDER_TARGET & resident XUMA textures COMMON -> PIXEL_SHADER_RESOURCE
        std::vector<D3D12_RESOURCE_BARRIER> pre_barriers;
        pre_barriers.reserve(bound_textures.size() + 1);
        D3D12_RESOURCE_BARRIER rt_in{};
        rt_in.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        rt_in.Transition.pResource = back_buffers[bb_idx].Get();
        rt_in.Transition.StateBefore = D3D12_RESOURCE_STATE_PRESENT;
        rt_in.Transition.StateAfter = D3D12_RESOURCE_STATE_RENDER_TARGET;
        rt_in.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
        pre_barriers.push_back(rt_in);

        for (ID3D12Resource* tr : bound_textures) {
            D3D12_RESOURCE_BARRIER tb{};
            tb.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
            tb.Transition.pResource = tr;
            tb.Transition.StateBefore = D3D12_RESOURCE_STATE_COMMON;
            tb.Transition.StateAfter = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;
            tb.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
            pre_barriers.push_back(tb);
        }
        cmd->ResourceBarrier(static_cast<UINT>(pre_barriers.size()), pre_barriers.data());

        D3D12_CPU_DESCRIPTOR_HANDLE rtv_h = rtv_heap->GetCPUDescriptorHandleForHeapStart();
        rtv_h.ptr += static_cast<SIZE_T>(bb_idx) * rtv_inc;
        const float clear_col[4] = {0.04f, 0.05f, 0.07f, 1.0f};
        cmd->ClearRenderTargetView(rtv_h, clear_col, 0, nullptr);
        cmd->OMSetRenderTargets(1, &rtv_h, FALSE, nullptr);

        D3D12_VIEWPORT vp{0.0f, 0.0f, static_cast<float>(kWinWidth), static_cast<float>(kWinHeight), 0.0f, 1.0f};
        D3D12_RECT sc{0, 0, static_cast<LONG>(kWinWidth), static_cast<LONG>(kWinHeight)};
        cmd->RSSetViewports(1, &vp);
        cmd->RSSetScissorRects(1, &sc);

        cmd->SetGraphicsRootSignature(root_sig.Get());
        ID3D12DescriptorHeap* heaps[] = {srv_heap.Get()};
        cmd->SetDescriptorHeaps(1, heaps);

        D3D12_VERTEX_BUFFER_VIEW vbv{};
        vbv.BufferLocation = vbs[bb_idx]->GetGPUVirtualAddress();
        vbv.SizeInBytes = static_cast<UINT>(verts.size() * sizeof(Vertex));
        vbv.StrideInBytes = sizeof(Vertex);
        cmd->IASetVertexBuffers(0, 1, &vbv);
        cmd->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);

        for (const auto& batch : canvas.batches()) {
            D3D12_GPU_DESCRIPTOR_HANDLE gpu_srv_h = srv_heap->GetGPUDescriptorHandleForHeapStart();
            gpu_srv_h.ptr += static_cast<UINT64>(base_srv + batch.srv_slot) * srv_inc;
            cmd->SetGraphicsRootDescriptorTable(0, gpu_srv_h);
            cmd->DrawInstanced(batch.vertex_count, 1, batch.start_vertex, 0);
        }

        // Transition Backbuffer -> PRESENT & XUMA textures back -> COMMON (Copy-Queue ready for demotion!)
        std::vector<D3D12_RESOURCE_BARRIER> post_barriers;
        post_barriers.reserve(bound_textures.size() + 1);
        D3D12_RESOURCE_BARRIER rt_out = rt_in;
        rt_out.Transition.StateBefore = D3D12_RESOURCE_STATE_RENDER_TARGET;
        rt_out.Transition.StateAfter = D3D12_RESOURCE_STATE_PRESENT;
        post_barriers.push_back(rt_out);

        for (ID3D12Resource* tr : bound_textures) {
            D3D12_RESOURCE_BARRIER tb{};
            tb.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
            tb.Transition.pResource = tr;
            tb.Transition.StateBefore = D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE;
            tb.Transition.StateAfter = D3D12_RESOURCE_STATE_COMMON;
            tb.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
            post_barriers.push_back(tb);
        }
        cmd->ResourceBarrier(static_cast<UINT>(post_barriers.size()), post_barriers.data());
        cmd->Close();

        ID3D12CommandList* lists[] = {cmd.Get()};
        direct_queue->ExecuteCommandLists(1, lists);
        swapchain->Present(smoke_frames > 0 ? 0 : 1, 0);

        // Signal Direct Queue & make Copy Queue GPU-wait on our draw before XUMA end_frame() runs LRU demotions
        xuma::FencePoint draw_pt{};
        (void)xuma_ctx.sync_manager().signal(xuma::QueueType::Direct, draw_pt);
        (void)xuma_ctx.sync_manager().gpu_wait(xuma::QueueType::Copy, draw_pt);
        frame_fences[bb_idx] = draw_pt;

        // Run XUMA Scheduler + Residency Pass using dynamic soft VRAM cap
        (void)xuma_ctx.end_frame(soft_cap);

        ++rendered_frames;
        if (smoke_frames > 0 && rendered_frames >= smoke_frames) {
            break;
        }
    }

    // 7. Strict Reverse-Order Teardown: wait GPU -> destroy XUMA resources -> detach XUMA -> release Host Engine D3D12
    (void)xuma_ctx.sync_manager().wait_idle(5000);

    const auto final_rs = rm.stats();
    const auto final_ts = xuma_ctx.transfer_manager().stats();
    const bool device_ok = SUCCEEDED(device->GetDeviceRemovedReason());

    if (tiled_h != xuma::kInvalidResource) rm.destroy(tiled_h);
    for (auto& z : zones) {
        if (z.tex != xuma::kInvalidResource) rm.destroy(z.tex);
        if (z.payload_buf != xuma::kInvalidResource) rm.destroy(z.payload_buf);
    }
    if (font_tex != xuma::kInvalidResource) rm.destroy(font_tex);

    xuma_ctx.shutdown();

    // Verify Host Device survived XUMA detach completely healthy
    const bool host_survived = device_ok && SUCCEEDED(device->GetDeviceRemovedReason());

    for (UINT i = 0; i < kBackBufferCount; ++i) {
        if (vbs[i] && vb_ptrs[i]) {
            vbs[i]->Unmap(0, nullptr);
            vb_ptrs[i] = nullptr;
        }
    }
    DestroyWindow(hwnd);

    if (smoke_frames > 0) {
        std::cout << "[XUMA SANDBOX SMOKE] Frames=" << rendered_frames
                  << " | HostDeviceHealthyAfterDetach=" << (host_survived ? "YES" : "NO")
                  << " | Demotions=" << final_rs.total_demotions
                  << " | Promotions=" << final_rs.total_promotions
                  << " | DiffSaved=" << fmt_mib(final_ts.total_bytes_skipped_by_diff) << "\n";
    }
    return host_survived ? 0 : 1;
}
