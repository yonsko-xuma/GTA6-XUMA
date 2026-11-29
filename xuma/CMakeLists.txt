cmake_minimum_required(VERSION 3.20)
project(xuma VERSION 0.1.0 LANGUAGES CXX C)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)

set(XUMA_CORE_SOURCES
    src/core/xuma_core.cpp
    src/core/xuma_profiler.cpp
    src/device/dx12_device_manager.cpp
    src/memory/tlsf_allocator.cpp
    src/memory/dx12_memory_manager.cpp
    src/sync/dx12_sync_manager.cpp
    src/transfer/dx12_transfer_manager.cpp
    src/resource/dx12_resource_manager.cpp
    src/sdk/xuma_c_api.cpp
)

add_library(xuma_core STATIC ${XUMA_CORE_SOURCES})
target_include_directories(xuma_core PUBLIC
    $<BUILD_INTERFACE:${CMAKE_CURRENT_SOURCE_DIR}/include>
    $<INSTALL_INTERFACE:include>
)
target_link_libraries(xuma_core PUBLIC d3d12 dxgi psapi advapi32)

add_library(xuma SHARED ${XUMA_CORE_SOURCES})
target_compile_definitions(xuma PRIVATE XUMA_BUILD_DLL)
target_include_directories(xuma PUBLIC
    $<BUILD_INTERFACE:${CMAKE_CURRENT_SOURCE_DIR}/include>
    $<INSTALL_INTERFACE:include>
)
target_link_libraries(xuma PRIVATE d3d12 dxgi psapi advapi32)

if (MSVC)
    foreach(tgt xuma_core xuma)
        target_compile_options(${tgt} PRIVATE /W4 /WX /permissive- /EHsc)
        target_compile_definitions(${tgt} PRIVATE WIN32_LEAN_AND_MEAN NOMINMAX UNICODE _UNICODE)
    endforeach()
endif()

add_executable(xuma_diag tools/xuma_diag/main.cpp)
target_link_libraries(xuma_diag PRIVATE xuma_core)

add_executable(xuma_demo tools/xuma_demo/main.cpp)
target_link_libraries(xuma_demo PRIVATE xuma_core)

add_executable(xuma_sandbox tools/xuma_sandbox/main.cpp)
target_link_libraries(xuma_sandbox PRIVATE xuma_core d3dcompiler user32 gdi32)

enable_testing()
add_executable(xuma_tests tests/xuma_tests.cpp)
target_link_libraries(xuma_tests PRIVATE xuma_core)
add_test(NAME xuma_full_suite COMMAND xuma_tests)
