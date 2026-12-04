param(
    [Parameter(Mandatory)] [string] $Executable,
    [Parameter(Mandatory)] [string] $NativeBin,
    [string] $ReferenceExecutable,
    [string] $ScratchDirectory = "build/mfs-smoke",
    [string] $NamingExecutable,
    [string] $PeerExecutable,
    [switch] $NamingTextMode
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$manifest = Join-Path $PSScriptRoot '../Cargo.toml'

function Get-LoopbackPort {
    $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
    $listener.Start()
    try { $listener.LocalEndpoint.Port }
    finally { $listener.Stop() }
}

function Wait-LogMatch([Diagnostics.Process] $Process, [string] $Log, [string] $Pattern) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        if (Test-Path -LiteralPath $Log) {
            $match = Select-String -LiteralPath $Log -Pattern $Pattern | Select-Object -First 1
            if ($match) { return $match.Matches[0] }
        }
        if ($Process.HasExited) { break }
        Start-Sleep -Milliseconds 100
    } while ($timer.Elapsed.TotalSeconds -lt 12)
    throw "Expected '$Pattern' in $Log"
}

function Invoke-MailSmoke([string] $Path, [string] $Label, [hashtable] $Naming) {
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
    if ($Naming) {
        $config = $config.Replace('DontUseNS = 1;', 'DontUseNS = 0;')
        $config += "`nNSHost = `"127.0.0.1:$($Naming.Port)`";`n"
        $config += "StringMsgFormat = $([int]$NamingTextMode.IsPresent);`n"
    }
    [IO.File]::WriteAllText((Join-Path $directory.FullName 'mail_forum_service.cfg'), $config)
    $port = Get-LoopbackPort
    $server = Start-Process -FilePath $exe -WorkingDirectory $directory.FullName -WindowStyle Hidden -PassThru `
        -ArgumentList '-A.', '-C.', '-L.', "-P$port", '--nobreak'
    try {
        cargo run --manifest-path $manifest --locked --offline --example mfs_wire_smoke -- $port $directory.FullName
        if ($LASTEXITCODE -ne 0) { throw "Rust wire client exited with $LASTEXITCODE" }
        if ($Naming) {
            $log = Join-Path $directory.FullName 'log.log'
            $serviceId = (Wait-LogMatch $server $log 'Registered service MFS-(\d+) at').Groups[1].Value
            if ($Naming.Peer) {
                Wait-LogMatch $server $log 'Registration Broadcast of the service NCP-17' | Out-Null
                Wait-LogMatch $Naming.Peer.Process $Naming.Peer.Log "Registration Broadcast of the service MFS-${serviceId} " | Out-Null
                Wait-LogMatch $Naming.Peer.Process $Naming.Peer.Log "connect ident .* MFS-${serviceId} " | Out-Null
            }
            Stop-NamingFixture $Naming
            Start-NamingFixture $Naming
            Wait-NamingRegistration $Naming 'MFS' $serviceId $port
            Write-Host "MFS re-registered with service ID $serviceId after the Naming Service restarted"
            if ($Naming.Peer) {
                Wait-NamingRegistration $Naming 'NCP' 17 $Naming.Peer.Port
                Stop-NamingFixture $Naming.Peer
                Wait-LogMatch $server $log 'Unregistration Broadcast of the service NCP-17' | Out-Null
                $namingLog = Join-Path $Naming.Directory 'log.log'
                Wait-LogMatch $Naming.Process $namingLog 'Removing the service NCP-17 because all services ACKd' | Out-Null
                Write-Host 'The two peers discovered each other, re-registered, and acknowledged the departing peer'
            }
        }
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

function Start-NamingFixture([hashtable] $Naming) {
    $directory = New-Item -ItemType Directory -Path (Join-Path $ScratchDirectory "naming-$([guid]::NewGuid())")
    $Naming.Directory = $directory.FullName
    $config = @"
DontUseNS = 1;
DontUseAES = 1;
BindAddress = "127.0.0.1";
WindowStyle = "NONE";
UniqueOnShardServices = {};
UniqueByMachineServices = {};
NSPort = $($Naming.Port);
BasePort = $($Naming.BasePort);
StringMsgFormat = $([int]$NamingTextMode.IsPresent);
"@
    [IO.File]::WriteAllText((Join-Path $directory.FullName 'naming_service.cfg'), $config)
    $settings = [Diagnostics.ProcessStartInfo]::new($Naming.Executable)
    $settings.WorkingDirectory = $directory.FullName
    $settings.UseShellExecute = $false
    $settings.RedirectStandardInput = $true
    $settings.CreateNoWindow = $true
    $settings.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
    foreach ($argument in '-A.', '-C.', '-L.', '--nobreak') {
        $settings.ArgumentList.Add($argument)
    }
    $Naming.Process = [Diagnostics.Process]::Start($settings)
}

function Wait-NamingRegistration([hashtable] $Naming, [string] $Name, [string] $ServiceId, [int] $Port) {
    $log = Join-Path $Naming.Directory 'log.log'
    $deadline = [Diagnostics.Stopwatch]::StartNew()
    do {
        if ($Naming.Process.HasExited) { break }
        $Naming.Process.StandardInput.WriteLine('nsServices')
        Start-Sleep -Milliseconds 250
        if (Test-Path -LiteralPath $log) {
            $report = Get-Content -LiteralPath $log -Raw
            if ($report -match "> ${Name}-${ServiceId}\s[^\r\n]*\r?\n[^\r\n]*'127\.0\.0\.1:$Port'") {
                return
            }
        }
    } while ($deadline.Elapsed.TotalSeconds -lt 12)
    throw "$Name did not re-register with its original service ID and bind address. Naming Service logs in $($Naming.Directory)"
}

function Stop-NamingFixture([hashtable] $Naming) {
    $process = $Naming.Process
    if (!$process) { return }
    if (!$process.HasExited) {
        $process.Kill()
        $process.WaitForExit()
    }
    $process.Dispose()
    $Naming.Process = $null
}

function Invoke-NamedMailSmoke {
    $naming = @{
        Executable = (Resolve-Path -LiteralPath $NamingExecutable).Path
        Port = Get-LoopbackPort
        BasePort = Get-LoopbackPort
        Process = $null
        Peer = $null
    }
    Start-NamingFixture $naming
    try {
        if ($PeerExecutable) {
            $naming.Peer = Start-NamingPeer $naming
            $port = (Wait-LogMatch $naming.Peer.Process $naming.Peer.Log 'Received the answer of the query port \((\d+)\)').Groups[1].Value
            $naming.Peer.Port = [int]$port
            Wait-LogMatch $naming.Peer.Process $naming.Peer.Log "Registered service NCP-17 at 127\.0\.0\.1:$port" | Out-Null
        }
        Invoke-MailSmoke $Executable 'rust-named' $naming
    } finally {
        if ($naming.Peer) { Stop-NamingFixture $naming.Peer }
        Stop-NamingFixture $naming
    }
}

function Start-NamingPeer([hashtable] $Naming) {
    $exe = (Resolve-Path -LiteralPath $PeerExecutable).Path
    $directory = New-Item -ItemType Directory -Path (Join-Path $ScratchDirectory "naming-peer-$([guid]::NewGuid())")
    $config = @"
DontUseNS = 0;
DontUseAES = 1;
BindAddress = "127.0.0.1";
WindowStyle = "NONE";
NSHost = "127.0.0.1:$($Naming.Port)";
SId = 17;
StringMsgFormat = $([int]$NamingTextMode.IsPresent);
"@
    [IO.File]::WriteAllText((Join-Path $directory.FullName 'naming_peer.cfg'), $config)
    $process = Start-Process -FilePath $exe -WorkingDirectory $directory.FullName -WindowStyle Hidden -PassThru `
        -ArgumentList '-A.', '-C.', '-L.', '--fulladminname=naming_peer', '--shortadminname=NCP', '--nobreak'
    return @{ Process = $process; Log = (Join-Path $directory.FullName 'log.log'); Port = 0 }
}

$originalPath = $env:Path
try {
    $env:Path = "$( (Resolve-Path -LiteralPath $NativeBin).Path );$originalPath"
    Invoke-MailSmoke $Executable 'rust'
    if ($ReferenceExecutable) { Invoke-MailSmoke $ReferenceExecutable 'cpp' }
    if ($NamingExecutable) { Invoke-NamedMailSmoke }
} finally {
    $env:Path = $originalPath
}
