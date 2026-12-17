$ErrorActionPreference = 'Stop'

$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$projectRoot = Split-Path -Parent $scriptDir
$outputDir = Join-Path $projectRoot 'src\main\binaries\whisper'
$outputPath = Join-Path $outputDir 'whisper.exe'
$vulkanOutputPath = Join-Path $outputDir 'whisper-vulkan.exe'
$tempRoot = [System.IO.Path]::GetFullPath([System.IO.Path]::GetTempPath())
$buildRoot = Join-Path $tempRoot ("poratake-whisper-" + [guid]::NewGuid().ToString('N'))
$sourceDir = Join-Path $buildRoot 'whisper.cpp'
$buildDir = Join-Path $sourceDir 'build'
$vulkanBuildDir = Join-Path $sourceDir 'build-vulkan'
$whisperCommit = '306c88f4d1286aec1bf96e544632897886af5501'
$hostArch = if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { 'arm64' } else { 'x64' }
$arch = if ($env:PORATAKE_WIN_ARCH) { $env:PORATAKE_WIN_ARCH } else { $hostArch }
$cmakeArch = if ($arch -eq 'arm64') { 'ARM64' } else { 'x64' }
$cmakeToolsetArgs = if ($arch -eq 'arm64') { @('-T', 'ClangCL') } else { @() }
$stampPath = Join-Path $outputDir '.whisper-win-build'
# Hash via .NET rather than Get-FileHash: that cmdlet lives in the autoloaded
# Microsoft.PowerShell.Utility module, which MSYS2 breaks by rewriting PSModulePath.
$scriptBytes = [System.IO.File]::ReadAllBytes($MyInvocation.MyCommand.Path)
$sha256 = [System.Security.Cryptography.SHA256]::Create()
try {
    $scriptHash = [System.BitConverter]::ToString($sha256.ComputeHash($scriptBytes)).Replace('-', '').ToLowerInvariant()
} finally {
    $sha256.Dispose()
}
$buildIdentity = "${scriptHash}:$arch"

if ($arch -ne 'x64' -and $arch -ne 'arm64') {
    throw "Unsupported PORATAKE_WIN_ARCH: $arch"
}

$hasVulkanSdk = (-not $env:PORATAKE_SKIP_WHISPER_VULKAN) -and $env:VULKAN_SDK -and (Test-Path -LiteralPath (Join-Path $env:VULKAN_SDK 'Include\vulkan\vulkan.h')) -and (Get-Command glslc -ErrorAction SilentlyContinue)

if ($env:PORATAKE_SKIP_WHISPER_VULKAN -and (Test-Path -LiteralPath $vulkanOutputPath)) {
    Remove-Item -LiteralPath $vulkanOutputPath -Force
}

if ((Test-Path -LiteralPath $outputPath) -and (Test-Path -LiteralPath $stampPath) -and ((Get-Content -LiteralPath $stampPath -Raw).Trim() -eq $buildIdentity)) {
    if (-not $hasVulkanSdk -or (Test-Path -LiteralPath $vulkanOutputPath)) {
        Write-Host 'whisper.exe already built, skipping.'
        exit 0
    }
}

if (-not (Get-Command git -ErrorAction SilentlyContinue)) {
    throw 'git is required to build whisper.cpp'
}

if (-not (Get-Command cmake -ErrorAction SilentlyContinue)) {
    throw 'CMake with the Visual Studio 2022 C++ toolchain is required to build whisper.cpp'
}

function Assert-WhisperCliFlags {
    param(
        [Parameter(Mandatory = $true)][string]$BinaryPath,
        [Parameter(Mandatory = $true)][string]$Label
    )
    $helpProcessInfo = [System.Diagnostics.ProcessStartInfo]::new()
    $helpProcessInfo.FileName = $BinaryPath
    $helpProcessInfo.Arguments = '--help'
    $helpProcessInfo.UseShellExecute = $false
    $helpProcessInfo.RedirectStandardOutput = $true
    $helpProcessInfo.RedirectStandardError = $true
    $helpProcessInfo.CreateNoWindow = $true
    $helpProcess = [System.Diagnostics.Process]::Start($helpProcessInfo)
    $standardOutput = $helpProcess.StandardOutput.ReadToEndAsync()
    $standardError = $helpProcess.StandardError.ReadToEndAsync()
    $helpProcess.WaitForExit()
    $helpOutput = $standardOutput.Result + $standardError.Result
    if (-not $helpOutput.Contains('-dtw')) {
        throw "$Label does not support DTW timestamps"
    }
    if (-not $helpOutput.Contains('-ojf')) {
        throw "$Label does not support JSON full output"
    }
}

function Build-WhisperVulkan {
    param(
        [Parameter(Mandatory = $true)][string]$SourceDir,
        [Parameter(Mandatory = $true)][string]$BuildDir,
        [Parameter(Mandatory = $true)][string]$CmakeArch,
        [string[]]$CmakeToolsetArgs = @(),
        [Parameter(Mandatory = $true)][ref]$Cli
    )
    $Cli.Value = $null
    cmake -S $SourceDir -B $BuildDir -A $CmakeArch @CmakeToolsetArgs -DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded -DBUILD_SHARED_LIBS=OFF -DGGML_NATIVE=OFF -DGGML_VULKAN=ON -DWHISPER_BUILD_TESTS=OFF -DWHISPER_BUILD_EXAMPLES=ON
    if ($LASTEXITCODE -ne 0) {
        $exitCode = $LASTEXITCODE
        $global:LASTEXITCODE = 0
        Write-Warning "Failed to configure Vulkan whisper.cpp (exit code $exitCode); skipping whisper-vulkan.exe"
        return
    }

    cmake --build $BuildDir --config Release --parallel
    if ($LASTEXITCODE -ne 0) {
        $exitCode = $LASTEXITCODE
        $global:LASTEXITCODE = 0
        Write-Warning "Failed to build Vulkan whisper.cpp (exit code $exitCode); skipping whisper-vulkan.exe"
        return
    }

    $foundCli = Get-ChildItem -Path $BuildDir -Recurse -File -Filter whisper-cli.exe |
        Where-Object { $_.FullName -match '[\\/]Release[\\/]' } |
        Select-Object -First 1
    if (-not $foundCli) {
        Write-Warning 'Vulkan whisper-cli.exe was not produced; skipping whisper-vulkan.exe'
        return
    }

    $Cli.Value = $foundCli
}

New-Item -ItemType Directory -Path $buildRoot | Out-Null

try {
    git init $sourceDir
    if ($LASTEXITCODE -ne 0) {
        throw 'Failed to initialize the whisper.cpp source directory'
    }
    git -C $sourceDir remote add origin https://github.com/ggml-org/whisper.cpp.git
    git -C $sourceDir fetch --depth 1 origin $whisperCommit
    git -C $sourceDir checkout --detach FETCH_HEAD
    if ($LASTEXITCODE -ne 0) {
        throw 'Failed to fetch the pinned whisper.cpp commit'
    }

    cmake -S $sourceDir -B $buildDir -A $cmakeArch @cmakeToolsetArgs -DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded -DBUILD_SHARED_LIBS=OFF -DGGML_NATIVE=OFF -DWHISPER_BUILD_TESTS=OFF -DWHISPER_BUILD_EXAMPLES=ON
    if ($LASTEXITCODE -ne 0) {
        throw 'Failed to configure whisper.cpp'
    }

    cmake --build $buildDir --config Release --parallel
    if ($LASTEXITCODE -ne 0) {
        throw 'Failed to build whisper.cpp'
    }

    $builtCli = Get-ChildItem -Path $buildDir -Recurse -File -Filter whisper-cli.exe |
        Where-Object { $_.FullName -match '[\\/]Release[\\/]' } |
        Select-Object -First 1

    if (-not $builtCli) {
        throw 'whisper-cli.exe was not produced'
    }

    if ($arch -eq $hostArch) {
        Assert-WhisperCliFlags -BinaryPath $builtCli.FullName -Label 'whisper-cli.exe'
    }

    $builtVulkanCli = $null
    if ($hasVulkanSdk) {
        Build-WhisperVulkan -SourceDir $sourceDir -BuildDir $vulkanBuildDir -CmakeArch $cmakeArch -CmakeToolsetArgs $cmakeToolsetArgs -Cli ([ref]$builtVulkanCli)
        if ($builtVulkanCli -and ($arch -eq $hostArch)) {
            Assert-WhisperCliFlags -BinaryPath $builtVulkanCli.FullName -Label 'whisper-vulkan.exe'
        }
    }

    New-Item -ItemType Directory -Path $outputDir -Force | Out-Null
    $nextOutput = Join-Path $outputDir ".whisper-next-$PID.exe"
    $nextStamp = Join-Path $outputDir ".whisper-stamp-next-$PID"
    Copy-Item -LiteralPath $builtCli.FullName -Destination $nextOutput -Force
    [System.IO.File]::WriteAllText($nextStamp, "$buildIdentity`n")
    Move-Item -LiteralPath $nextOutput -Destination $outputPath -Force
    if ($builtVulkanCli) {
        $nextVulkanOutput = Join-Path $outputDir ".whisper-vulkan-next-$PID.exe"
        Copy-Item -LiteralPath $builtVulkanCli.FullName -Destination $nextVulkanOutput -Force
        Move-Item -LiteralPath $nextVulkanOutput -Destination $vulkanOutputPath -Force
    }
    Move-Item -LiteralPath $nextStamp -Destination $stampPath -Force
    Write-Host "Built $outputPath"
} finally {
    $resolvedBuildRoot = [System.IO.Path]::GetFullPath($buildRoot)
    if ($resolvedBuildRoot.StartsWith($tempRoot, [System.StringComparison]::OrdinalIgnoreCase) -and (Test-Path -LiteralPath $resolvedBuildRoot)) {
        Remove-Item -LiteralPath $resolvedBuildRoot -Recurse -Force
    }
}
