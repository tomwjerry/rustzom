param(
    [Parameter(Mandatory)] [string] $Executable,
    [Parameter(Mandatory)] [string] $NativeBin,
    [string] $ReferenceExecutable,
    [string] $ScratchDirectory = "build/su-smoke"
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Invoke-UnifierStartup([string] $Path, [string] $Label) {
    $exe = (Resolve-Path -LiteralPath $Path).Path
    $run = New-Item -ItemType Directory -Path (Join-Path $ScratchDirectory "$Label-$([guid]::NewGuid())")
    $config = @'
DontUseNS = 1;
DontUseAES = 1;
BindAddress = "127.0.0.1";
WindowStyle = "NONE";
AESAliasName = "su";
StartCommands = {
    "moduleManager.createModule StandardGateway su_fixture",
    "moduleManager.dump"
};
'@
    [IO.File]::WriteAllText((Join-Path $run.FullName 'shard_unifier_service.cfg'), $config)
    $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
    $listener.Start()
    $port = $listener.LocalEndpoint.Port
    $listener.Stop()

    $server = Start-Process -FilePath $exe -WorkingDirectory $run.FullName -WindowStyle Hidden -PassThru `
        -ArgumentList '-A.', '-C.', '-L.', "-P$port", '-Q', '--nobreak'
    try {
        if (!$server.WaitForExit(15000)) { throw "$Label startup timed out. Logs in $run" }
        if ($server.ExitCode -ne 0) { throw "$Label exited with $($server.ExitCode). Logs in $run" }
        $trace = Get-Content -Raw -LiteralPath (Join-Path $run.FullName 'shard_unifier_service.log')
        $factories = 'StandardGateway', 'RingSessionManager', 'LoginService', 'CharacterSynchronisation',
            'EntityLocator', 'MailForumNotifierFwd', 'ChatUnifierServer', 'AdminExecutorServiceClient', 'CommandExecutor'
        foreach ($factory in $factories) {
            if ($trace -cnotmatch "\b$factory : OK\b") { throw "$Label did not register $factory. Logs in $run" }
        }
        if ($trace -cnotmatch "Creating module 'su_fixture' of class 'StandardGateway'" -or
            $trace -cnotmatch 'Service initialized, executing StartCommands') {
            throw "$Label did not run the startup commands. Logs in $run"
        }
        Write-Host "$Label passed Shard Unifier startup and module registration checks"
    } finally {
        if (!$server.HasExited) {
            $server.Kill()
            $server.WaitForExit()
        }
        $server.Dispose()
    }
}

$originalPath = $env:Path
try {
    $env:Path = "$( (Resolve-Path -LiteralPath $NativeBin).Path );$originalPath"
    Invoke-UnifierStartup $Executable 'rust'
    if ($ReferenceExecutable) { Invoke-UnifierStartup $ReferenceExecutable 'cpp' }
} finally {
    $env:Path = $originalPath
}
