#define WIN32_LEAN_AND_MEAN

#include <windows.h>
#include <d3d11.h>
#include <dxgi1_6.h>
#include <dxcore.h>
#include <wrl/client.h>

#include <iostream>

using Microsoft::WRL::ComPtr;

static void report(const wchar_t* role, const DXGI_ADAPTER_DESC1& desc, IDXCoreAdapterFactory* core) {
    std::wcout << role << L" description=\"" << desc.Description
               << L"\" vendor=0x" << std::hex << desc.VendorId
               << L" device=0x" << desc.DeviceId << L" DXGI_flags=0x" << desc.Flags
               << L" software_flag=" << ((desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE) != 0)
               << L" LUID=" << desc.AdapterLuid.HighPart << L":" << desc.AdapterLuid.LowPart;
    ComPtr<IDXCoreAdapter> adapter;
    bool hardware = false;
    if (core && SUCCEEDED(core->GetAdapterByLuid(desc.AdapterLuid, IID_PPV_ARGS(&adapter))) &&
        SUCCEEDED(adapter->GetProperty(DXCoreAdapterProperty::IsHardware, &hardware))) {
        std::wcout << L" DXCore_IsHardware=" << hardware;
    } else {
        std::wcout << L" DXCore_IsHardware=unavailable";
    }
    std::wcout << std::endl;
}

int wmain() {
    ComPtr<IDXGIFactory6> factory;
    if (FAILED(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory)))) return 1;
    ComPtr<IDXCoreAdapterFactory> core;
    DXCoreCreateAdapterFactory(IID_PPV_ARGS(&core));

    const D3D_FEATURE_LEVEL levels[] = {
        D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1,
    };
    for (UINT index = 0; ; ++index) {
        ComPtr<IDXGIAdapter> base;
        if (FAILED(factory->EnumAdapters(index, &base))) return 2;
        ComPtr<IDXGIAdapter1> adapter;
        DXGI_ADAPTER_DESC1 desc{};
        if (FAILED(base.As(&adapter)) || FAILED(adapter->GetDesc1(&desc))) return 3;
        report(L"Enumerated", desc, core.Get());

        ComPtr<ID3D11Device> device;
        ComPtr<ID3D11DeviceContext> context;
        D3D_FEATURE_LEVEL level{};
        if (FAILED(D3D11CreateDevice(adapter.Get(), D3D_DRIVER_TYPE_UNKNOWN, nullptr,
                                     D3D11_CREATE_DEVICE_BGRA_SUPPORT, levels, ARRAYSIZE(levels),
                                     D3D11_SDK_VERSION, &device, &level, &context))) continue;
        D3D11_FEATURE_DATA_D3D10_X_HARDWARE_OPTIONS options{};
        if (FAILED(device->CheckFeatureSupport(D3D11_FEATURE_D3D10_X_HARDWARE_OPTIONS,
                                               &options, sizeof(options))) ||
            !options.ComputeShaders_Plus_RawAndStructuredBuffers_Via_Shader_4_x) continue;

        report(L"Selected", desc, core.Get());
        ComPtr<IDXGIDevice> dxgiDevice;
        ComPtr<IDXGIAdapter> deviceBase;
        ComPtr<IDXGIAdapter1> deviceAdapter;
        DXGI_ADAPTER_DESC1 deviceDesc{};
        if (FAILED(device.As(&dxgiDevice)) || FAILED(dxgiDevice->GetAdapter(&deviceBase)) ||
            FAILED(deviceBase.As(&deviceAdapter)) || FAILED(deviceAdapter->GetDesc1(&deviceDesc))) return 4;
        report(L"DeviceAdapter", deviceDesc, core.Get());

        ComPtr<IDXGIAdapter1> warp;
        DXGI_ADAPTER_DESC1 warpDesc{};
        if (SUCCEEDED(factory->EnumWarpAdapter(IID_PPV_ARGS(&warp))) &&
            SUCCEEDED(warp->GetDesc1(&warpDesc))) report(L"ExplicitWarp", warpDesc, core.Get());
        return 0;
    }
}
