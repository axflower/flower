#requires -Version 7.2
# The broker checks the real Windows elevation flag on both ends of each pipe.
# Hosted Windows jobs run as administrators even with a restricted Basic User
# token. Run just the pipe suite under a temporary standard user on that VM.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
$admin = $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if ($admin -and ($env:GITHUB_ACTIONS -cne 'true' -or $env:RUNNER_OS -cne 'Windows' -or
        $env:FLOWER_TEST_RUNNER -cne 'github-hosted')) {
    throw 'Run this script from a non-elevated shell outside GitHub-hosted Windows jobs.'
}

function Invoke-PipeTests([string] $Binary, [string] $Scratch) {
    $filter = 'ai::ipc::platform::tests::'
    $expected = @(& $Binary --list $filter | Where-Object {
        $_.StartsWith($filter) -and $_.EndsWith(': test')
    } | ForEach-Object { $_ -replace ': test$', '' })
    if ($LASTEXITCODE -ne 0 -or $expected.Count -lt 8) { throw 'Incomplete IPC test discovery' }

    $options = @{
        FilePath = $Binary
        ArgumentList = @($filter, '--test-threads=1', '--color=never', '--format=pretty')
        WorkingDirectory = $Scratch
        RedirectStandardOutput = Join-Path $Scratch 'ipc.stdout'
        RedirectStandardError = Join-Path $Scratch 'ipc.stderr'
        WindowStyle = 'Hidden'
        UseNewEnvironment = $true
        Wait = $true
        PassThru = $true
    }
    $user = $null
    $password = [Security.SecureString]::new()
    try {
        if ($admin) {
            $name = 'FlowerCI' + [guid]::NewGuid().ToString('N').Substring(0, 10)
            foreach ($alphabet in (@('ABCDEFGHIJKLMNOPQRSTUVWXYZ', 'abcdefghijklmnopqrstuvwxyz', '0123456789', '!#%+') * 8)) {
                $password.AppendChar($alphabet[[Security.Cryptography.RandomNumberGenerator]::GetInt32($alphabet.Length)])
            }
            $password.MakeReadOnly()
            $user = New-LocalUser -Name $name -Password $password -UserMayNotChangePassword -AccountExpires (Get-Date).AddMinutes(10)
            $users = Get-LocalGroup -SID 'S-1-5-32-545'
            if ($user.SID.Value -notin @(Get-LocalGroupMember -Group $users | ForEach-Object { $_.SID.Value })) {
                Add-LocalGroupMember -Group $users -Member $user
            }
            # Give the fixture read/execute access to one copy, never the checkout.
            $dir = New-Item -ItemType Directory -Path (Join-Path $Scratch 'ipc')
            $acl = Get-Acl -LiteralPath $dir.FullName
            $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
                $user.SID, 'ReadAndExecute', 'ContainerInherit,ObjectInherit', 'None', 'Allow'))
            Set-Acl -LiteralPath $dir.FullName -AclObject $acl
            $options.WorkingDirectory = $dir.FullName
            $options.FilePath = Join-Path $dir.FullName 'flower-ipc-tests.exe'
            Copy-Item -LiteralPath $Binary -Destination $options.FilePath
            $options.Credential = [PSCredential]::new("$env:COMPUTERNAME\$name", $password)
        }
        $process = Start-Process @options
    } finally {
        $password.Dispose()
        if ($null -ne $user) { Remove-LocalUser -SID $user.SID }
    }
    $lines = @(Get-Content -LiteralPath $options.RedirectStandardOutput)
    $lines | Write-Host
    Get-Content -LiteralPath $options.RedirectStandardError | Write-Host
    if ($process.ExitCode -ne 0) { throw "IPC tests exited with $($process.ExitCode)" }
    foreach ($test in $expected) {
        if ($lines -cnotcontains "test $test ... ok") { throw "Missing IPC result for $test" }
    }
    return $filter
}

Push-Location -LiteralPath (Resolve-Path "$PSScriptRoot/../..")
try {
    $root = $env:RUNNER_TEMP ?? [IO.Path]::GetTempPath()
    $scratch = New-Item -ItemType Directory -Path (Join-Path $root "flower-tests-$([guid]::NewGuid())")
    $env:FLOWER_TEST_SCRATCH = $scratch.FullName
    # Desktop popup hit tests share coordinates and must not overlap.
    $env:RUST_TEST_THREADS = '1'
    $binaries = @(cargo test --lib --locked --no-run --message-format=json-render-diagnostics |
        ForEach-Object { $_ | ConvertFrom-Json } | Where-Object {
            $_.reason -eq 'compiler-artifact' -and $_.target.name -ceq 'flower' -and $_.profile.test -and $_.executable
        } | ForEach-Object { $_.executable })
    if ($LASTEXITCODE -ne 0 -or $binaries.Count -ne 1) { throw 'Expected one Flower library test executable' }
    $passed = Invoke-PipeTests $binaries[0] $scratch.FullName
    # Only exclude the module whose individual results were all checked above.
    cargo test --workspace --locked -- --skip $passed
    if ($LASTEXITCODE -ne 0) { throw 'Workspace tests failed' }
    cargo test --lib --locked --target i686-pc-windows-msvc -- native_tsf_clipboard native_host_boundary_writable_acp_keys_and_commit native_owned_popup
    if ($LASTEXITCODE -ne 0) { throw 'WOW64 tests failed' }
} finally {
    Pop-Location
}
