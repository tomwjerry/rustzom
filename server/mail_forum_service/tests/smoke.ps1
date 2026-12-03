param(
    [Parameter(Mandatory)] [string] $Executable,
    [Parameter(Mandatory)] [string] $NativeBin,
    [string] $ReferenceExecutable,
    [string] $ScratchDirectory = "build/mfs-smoke"
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$manifest = Join-Path $PSScriptRoot '../Cargo.toml'

function Invoke-MailSmoke([string] $Path, [string] $Label) {
    $exe = (Resolve-Path -LiteralPath $Path).Path
    $directory = New-Item -ItemType Directory -Path (Join-Path $ScratchDirectory "$Label-$([guid]::NewGuid())")
    $alice = Join-Path $directory.FullName 'www/901/al/alice'
    $beatrice = Join-Path $directory.FullName 'www/901/be/beatrice'
    $guild = Join-Path $directory.FullName 'www/901/te/test_guild'
    $incoming = Join-Path $directory.FullName 'www/incoming'
    New-Item -ItemType Directory -Path $alice, $beatrice, "$beatrice.deleted.00000", $guild, $incoming | Out-Null
    [IO.File]::WriteAllText("$alice/new_mails", '1')
    [IO.File]::WriteAllText("$alice/mail.index", 'old')
    [IO.File]::WriteAllText("$alice/mail_1.html", 'message')
    [IO.File]::WriteAllText("$beatrice/mail.index", 'new')
    [IO.File]::WriteAllText("$beatrice.deleted.00000/mail.index", 'previous')
    [IO.File]::WriteAllText("$guild/forum.index", 'forum')
    $config = @'
DontUseNS = 1;
DontUseAES = 1;
BindAddress = "127.0.0.1";
WindowStyle = "NONE";
HoFEnableGenerator = 0;
WebRootDirectory = "www";
IncomingMailDirectory = "incoming";
AESAliasName = "mfs";
'@
    [IO.File]::WriteAllText((Join-Path $directory.FullName 'mail_forum_service.cfg'), $config)
    $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
    $listener.Start()
    $port = $listener.LocalEndpoint.Port
    $listener.Stop()
    $server = Start-Process -FilePath $exe -WorkingDirectory $directory.FullName -WindowStyle Hidden -PassThru `
        -ArgumentList '-A.', '-C.', '-L.', "-P$port", '--nobreak'
    try {
        cargo run --manifest-path $manifest --locked --offline --example mfs_wire_smoke -- $port $directory.FullName
        if ($LASTEXITCODE -ne 0) { throw "Rust wire client exited with $LASTEXITCODE" }
        Write-Host "$Label passed mail/forum loopback checks"
    } catch {
        throw "$Label failed. Fixture and logs in $($directory.FullName). $($_.Exception.Message)"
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
    Invoke-MailSmoke $Executable 'rust'
    if ($ReferenceExecutable) { Invoke-MailSmoke $ReferenceExecutable 'cpp' }
} finally {
    $env:Path = $originalPath
}
