// Test client only. Exercise the stock Shell, no UI, extension or key input.
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <shellapi.h>
#include <shobjidl.h>
#include <wrl/client.h>
#include <cwchar>
#include <cstdio>
#include <string>

using Microsoft::WRL::ComPtr;

static HRESULT rename_item(const std::wstring &old_name, PCWSTR new_name) {
    ComPtr<IShellItem> source;
    HRESULT hr = SHCreateItemFromParsingName(old_name.c_str(), nullptr, IID_PPV_ARGS(&source));
    if (FAILED(hr)) return hr;
    ComPtr<IFileOperation> operation;
    hr = CoCreateInstance(CLSID_FileOperation, nullptr, CLSCTX_INPROC_SERVER,
                          IID_PPV_ARGS(&operation));
    if (FAILED(hr)) return hr;
    hr = operation->SetOperationFlags(FOF_NO_UI | FOFX_EARLYFAILURE);
    if (FAILED(hr)) return hr;
    hr = operation->RenameItem(source.Get(), new_name, nullptr);
    if (FAILED(hr)) return hr;
    hr = operation->PerformOperations();
    BOOL aborted = TRUE;
    HRESULT checked = operation->GetAnyOperationsAborted(&aborted);
    if (FAILED(hr)) return hr;
    if (FAILED(checked)) return checked;
    return aborted ? HRESULT_FROM_WIN32(ERROR_CANCELLED) : S_OK;
}

int wmain(int argc, wchar_t **argv) {
    if (argc != 2 || std::wcslen(argv[1]) != 3 || argv[1][0] < L'D' ||
        argv[1][0] > L'Z' || argv[1][1] != L':' || argv[1][2] != L'\\') return 2;
    wchar_t fs[64] = {};
    if (!GetVolumeInformationW(argv[1], nullptr, 0, nullptr, nullptr, nullptr,
                               fs, ARRAYSIZE(fs)) || !wcsstr(fs, L"LayerFS")) return 3;
    ULARGE_INTEGER total = {}, free_bytes = {};
    ULARGE_INTEGER available = {};
    if (!GetDiskFreeSpaceExW(argv[1], &available, &total, &free_bytes)) {
        std::printf("Volume query failure %lu\n", GetLastError());
        return 6;
    }
    std::printf("Volume total %llu free %llu available %llu\n",
                total.QuadPart, free_bytes.QuadPart, available.QuadPart);
    if (total.QuadPart != (1ULL << 42) || free_bytes.QuadPart != total.QuadPart) return 6;
    if (FAILED(CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED))) return 4;
    const std::wstring root(argv[1]);
    HRESULT hr = rename_item(root + L"shell-before\\from.txt", L"after-\u6539.txt");
    std::printf("Shell file 0x%08lx\n", static_cast<unsigned long>(hr));
    if (SUCCEEDED(hr)) {
        hr = rename_item(root + L"shell-before", L"shell-after");
        std::printf("Shell directory 0x%08lx\n", static_cast<unsigned long>(hr));
    }
    CoUninitialize();
    return FAILED(hr) ? 5 : 0;
}
