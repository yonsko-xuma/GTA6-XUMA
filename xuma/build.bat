@echo off
setlocal EnableDelayedExpansion

set "ROOT=%~dp0"
set "BUILD=%ROOT%build"
if not exist "%BUILD%" mkdir "%BUILD%"
if not exist "%BUILD%\obj" mkdir "%BUILD%\obj"
if not exist "%BUILD%\obj_dll" mkdir "%BUILD%\obj_dll"

set "VCVARS=C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat"
if not exist "%VCVARS%" (
    set "VCVARS=C:\Program Files (x86)\Microsoft Visual Studio\2022\Community\VC\Auxiliary\Build\vcvars64.bat"
)
if not exist "%VCVARS%" (
    echo [ERROR] Could not locate Visual Studio 2022 vcvars64.bat
    exit /b 1
)

call "%VCVARS%" >nul 2>&1
if errorlevel 1 (
    echo [ERROR] Failed to initialize MSVC x64 environment.
    exit /b 1
)

set "CXXFLAGS=/nologo /std:c++20 /W4 /WX /permissive- /EHsc /O2 /MD /DWIN32_LEAN_AND_MEAN /DNOMINMAX /DUNICODE /D_UNICODE /I"%ROOT%include""
set "LIBS=d3d12.lib dxgi.lib psapi.lib advapi32.lib"

set "SRCS=src\core\xuma_core.cpp src\core\xuma_profiler.cpp src\device\dx12_device_manager.cpp src\memory\tlsf_allocator.cpp src\memory\dx12_memory_manager.cpp src\sync\dx12_sync_manager.cpp src\transfer\dx12_transfer_manager.cpp src\resource\dx12_resource_manager.cpp src\sdk\xuma_c_api.cpp"

echo [XUMA] Compiling static xuma_core objects (C++20 /W4 /WX)...
set "OBJS="
for %%S in (%SRCS%) do (
    set "NAME=%%~nS"
    cl %CXXFLAGS% /c "%ROOT%%%S" /Fo"%BUILD%\obj\!NAME!.obj"
    if errorlevel 1 exit /b 1
    set "OBJS=!OBJS! "%BUILD%\obj\!NAME!.obj""
)

echo [XUMA] Archiving xuma_core.lib...
lib /nologo /OUT:"%BUILD%\xuma_core.lib" %OBJS%
if errorlevel 1 exit /b 1

echo [XUMA] Building shared SDK xuma.dll...
cl %CXXFLAGS% /DXUMA_BUILD_DLL /c "%ROOT%src\sdk\xuma_c_api.cpp" /Fo"%BUILD%\obj_dll\xuma_c_api.obj"
if errorlevel 1 exit /b 1
link /nologo /DLL /OUT:"%BUILD%\xuma.dll" /IMPLIB:"%BUILD%\xuma.lib" "%BUILD%\obj_dll\xuma_c_api.obj" "%BUILD%\xuma_core.lib" %LIBS%
if errorlevel 1 exit /b 1

echo [XUMA] Building xuma_diag.exe...
cl %CXXFLAGS% "%ROOT%tools\xuma_diag\main.cpp" /Fo"%BUILD%\obj\xuma_diag.obj" /Fe:"%BUILD%\xuma_diag.exe" /link "%BUILD%\xuma_core.lib" %LIBS%
if errorlevel 1 exit /b 1

echo [XUMA] Building xuma_demo.exe...
cl %CXXFLAGS% "%ROOT%tools\xuma_demo\main.cpp" /Fo"%BUILD%\obj\xuma_demo.obj" /Fe:"%BUILD%\xuma_demo.exe" /link "%BUILD%\xuma_core.lib" %LIBS%
if errorlevel 1 exit /b 1

echo [XUMA] Building xuma_sandbox.exe...
cl %CXXFLAGS% "%ROOT%tools\xuma_sandbox\main.cpp" /Fo"%BUILD%\obj\xuma_sandbox.obj" /Fe:"%BUILD%\xuma_sandbox.exe" /link "%BUILD%\xuma_core.lib" %LIBS% d3dcompiler.lib user32.lib gdi32.lib
if errorlevel 1 exit /b 1

echo [XUMA] Building xuma_tests.exe...
cl %CXXFLAGS% "%ROOT%tests\xuma_tests.cpp" /Fo"%BUILD%\obj\xuma_tests.obj" /Fe:"%BUILD%\xuma_tests.exe" /link "%BUILD%\xuma_core.lib" %LIBS%
if errorlevel 1 exit /b 1

echo [XUMA] Build succeeded:
echo   - %BUILD%\xuma_core.lib
echo   - %BUILD%\xuma.dll (+ xuma.lib)
echo   - %BUILD%\xuma_diag.exe
echo   - %BUILD%\xuma_demo.exe
echo   - %BUILD%\xuma_sandbox.exe
echo   - %BUILD%\xuma_tests.exe
exit /b 0
