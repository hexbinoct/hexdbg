@echo off
rem NativeAOT publish of the C# S0 arm.
rem
rem ROADMAP 10.1/10.3 name the C# candidate as "ClrDebug + NativeAOT" and write the
rem pass/fail thresholds against "C#-AOT", so the JIT build is not the arm the decision is
rem about. Two things the plain publish needs help with on this machine:
rem   * AOT requires a self-contained publish; the csproj sets SelfContained=false.
rem   * ILC shells out to vswhere.exe for the MSVC linker and the VS Installer directory is
rem     not on PATH, so we run under VsDevCmd to get the whole native toolchain.

set VSDEVCMD=D:\Installations\Microsoft Visual Studio\2022\Professional\Common7\Tools\VsDevCmd.bat
if not exist "%VSDEVCMD%" (
    echo VsDevCmd not found at "%VSDEVCMD%"
    exit /b 2
)

call "%VSDEVCMD%" -arch=x64 -host_arch=x64 >nul
if errorlevel 1 (
    echo VsDevCmd failed
    exit /b 1
)

dotnet publish "%~dp0..\spike-s0\src\Harness.CSharp\Harness.CSharp.csproj" ^
    -c Release -r win-x64 ^
    -p:PublishAot=true -p:SelfContained=true -p:InvariantGlobalization=true ^
    --nologo
exit /b %errorlevel%
