param(
    [Parameter(Mandatory)] [string] $Executable,
    [Parameter(Mandatory)] [string] $NativeBin,
    [Parameter(Mandatory)] [string] $SheetId,
    [string] $ReferenceExecutable,
    [string] $ScratchDirectory = "build/backup-smoke"
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Read-Bytes($Stream, [int] $Count) {
    if ($Count -lt 0 -or $Count -gt 1000000) { throw "Invalid fixture packet length $Count" }
    $buffer = [byte[]]::new($Count)
    $Stream.ReadExactly($buffer, 0, $Count)
    return ,$buffer
}

function Read-Text($Reader) {
    return [Text.Encoding]::UTF8.GetString((Read-Bytes $Reader.BaseStream $Reader.ReadInt32()))
}

function Write-Text($Writer, [string] $Text) {
    $bytes = [Text.Encoding]::UTF8.GetBytes($Text)
    $Writer.Write([int]$bytes.Length)
    $Writer.Write($bytes)
}

function Send-Message($Stream, [uint32] $Sequence, [string] $Name, [scriptblock] $WriteBody) {
    $memory = [IO.MemoryStream]::new()
    $writer = [IO.BinaryWriter]::new($memory)
    try {
        $writer.Write($Sequence)
        $writer.Write([byte]0)
        Write-Text $writer $Name
        & $WriteBody $writer
        $body = $memory.ToArray()
    } finally { $writer.Dispose() }
    $header = [BitConverter]::GetBytes([Net.IPAddress]::HostToNetworkOrder([int]$body.Length))
    $Stream.Write($header, 0, $header.Length)
    $Stream.Write($body, 0, $body.Length)
}

function Receive-Message($Stream, [string] $Name) {
    $length = [Net.IPAddress]::NetworkToHostOrder([BitConverter]::ToInt32((Read-Bytes $Stream 4)))
    $reply = [IO.BinaryReader]::new([IO.MemoryStream]::new((Read-Bytes $Stream $length)))
    [void]$reply.ReadUInt32()
    [void]$reply.ReadByte()
    if ((Read-Text $reply) -cne $Name) {
        $reply.Dispose()
        throw "Expected $Name from the backup service"
    }
    return $reply
}

function Receive-File($Stream, [uint32] $RequestId) {
    $reply = Receive-Message $Stream 'bs_file'
    try {
        if ($reply.ReadUInt32() -ne $RequestId) { throw 'Unexpected backup response ID' }
        $name = Read-Text $reply
        $timestamp = $reply.ReadUInt32()
        $size = $reply.ReadUInt32()
        $payload = Read-Bytes $reply.BaseStream $reply.ReadInt32()
        if ($size -ne $payload.Length -or ($size -gt 0 -and $timestamp -eq 0)) { throw 'Incorrect file metadata' }
        return @{ name = $name; hex = [Convert]::ToHexString($payload); size = $size }
    } finally { $reply.Dispose() }
}

function Get-ReadMode($Stream, [uint32] $Sequence) {
    Send-Message $Stream $Sequence GET_READ_MODE {}
    $reply = Receive-Message $Stream 'BS_READ_MODE'
    try { return $reply.ReadBoolean() } finally { $reply.Dispose() }
}

function Test-LogMessage([string] $Path, [string] $Message) {
    try {
        $file = [IO.File]::Open($Path, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::ReadWrite)
        $reader = [IO.StreamReader]::new($file)
        try { return $reader.ReadToEnd().Contains($Message) } finally { $reader.Dispose() }
    } catch [IO.IOException] {
        return $false
    }
}

function Get-FileClass($Stream, [uint32] $Sequence, [bool] $Wildcard) {
    Send-Message $Stream $Sequence GET_FILE_CLASS {
        param($out)
        $out.Write([uint32]91)
        Write-Text $out 'classes'
        $out.Write([int32]2)
        if ($Wildcard) {
            $out.Write([int32]1)
            Write-Text $out 'save-*.bin'
            $out.Write([int32]1)
            Write-Text $out '*'
        } else {
            $out.Write([int32]3)
            Write-Text $out 'save-a.bin'
            Write-Text $out 'save-z.bin'
            Write-Text $out 'missing.bin'
            $out.Write([int32]1)
            Write-Text $out 'other.bin'
        }
    }
    $reply = Receive-Message $Stream 'BS_FILE_CLASS'
    try {
        if ($reply.ReadUInt32() -ne 91 -or $reply.ReadInt32() -ne 3) { throw 'Unexpected class reply ID or size' }
        $entries = @(1..3 | ForEach-Object {
            $file = Read-Text $reply
            $time = $reply.ReadUInt32()
            $size = $reply.ReadUInt32()
            "$file,$time,$size"
        })
        return ,$entries
    } finally { $reply.Dispose() }
}

function Get-FixturePorts {
    $listeners = @(1..3 | ForEach-Object { [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0) })
    try {
        foreach ($listener in $listeners) { $listener.Start() }
        return $listeners | ForEach-Object { $_.LocalEndpoint.Port }
    } finally { foreach ($listener in $listeners) { $listener.Stop() } }
}

function Connect-Fixture([int] $Port, $Process, [string] $LogDirectory) {
    $deadline = [DateTime]::UtcNow.AddSeconds(12)
    while ([DateTime]::UtcNow -lt $deadline) {
        if ($Process.HasExited) { throw "Backup service exited with $($Process.ExitCode). Logs in $LogDirectory" }
        $client = [Net.Sockets.TcpClient]::new()
        try {
            $client.Connect([Net.IPAddress]::Loopback, $Port)
            $client.ReceiveTimeout = 4000
            $client.SendTimeout = 4000
            return $client
        } catch [Net.Sockets.SocketException] {
            $client.Dispose()
            Start-Sleep -Milliseconds 100
        }
    }
    throw "Backup service did not open its fixture port. Logs in $LogDirectory"
}

function Start-BackupFixture([string] $Path, [string] $Label, [int] $MasterPort = 0, [bool] $ConsolePipe = $false) {
    $exe = (Resolve-Path -LiteralPath $Path).Path
    $directory = New-Item -ItemType Directory -Path (Join-Path $ScratchDirectory "$Label-$([guid]::NewGuid())")
    $writePort, $readPort, $webPort = Get-FixturePorts
    $readMode = if ($MasterPort -eq 0) { 1 } else { 0 }
    $alias = if ($MasterPort -eq 0) { 'bms_master' } else { 'bms_slave' }
    $master = if ($MasterPort -eq 0) { '' } else { "127.0.0.1:$MasterPort" }
    $config = @"
DontUseNS = 1;
DontUseAES = 1;
BindAddress = "127.0.0.1";
WindowStyle = "NONE";
SaveShardRoot = "store";
AESAliasName = "$alias";
MasterBSHost = "$master";
BSReadState = $readMode;
UseTempFile = 1;
WebPort = $webPort;
L3ListeningPort = $readPort;
"@
    [IO.File]::WriteAllText((Join-Path $directory.FullName 'backup_smoke.cfg'), $config)
    Copy-Item -LiteralPath $SheetId -Destination (Join-Path $directory.FullName 'sheet_id.bin')
    $arguments = '-A.', '-C.', '-L.', "-P$writePort", '--fullname=backup_smoke', '--nobreak'
    if ($ConsolePipe) {
        $settings = [Diagnostics.ProcessStartInfo]::new($exe)
        $settings.WorkingDirectory = $directory.FullName
        $settings.UseShellExecute = $false
        $settings.RedirectStandardInput = $true
        $settings.CreateNoWindow = $true
        $settings.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
        foreach ($argument in $arguments) { $settings.ArgumentList.Add($argument) }
        $server = [Diagnostics.Process]::Start($settings)
    } else {
        $server = Start-Process -FilePath $exe -WorkingDirectory $directory.FullName -WindowStyle Hidden -PassThru -ArgumentList $arguments
    }
    return @{ process = $server; directory = $directory; writePort = $writePort; readPort = $readPort }
}

function Identify-Egs($Stream) {
    Send-Message $Stream 0 UN_SIDENT {
        param($out)
        Write-Text $out 'EGS'
        $out.Write([uint16]0)
        $out.Write([byte]0)
        $out.Write($true)
    }
}

function Get-StallNotice($Stream) {
    $notice = Receive-Message $Stream 'STALL_MODE'
    try {
        $result = @{ stalled = $notice.ReadBoolean(); reason = (Read-Text $notice) }
        if ($notice.BaseStream.Position -ne $notice.BaseStream.Length) { throw 'Unexpected stall notice data' }
        return $result
    } finally { $notice.Dispose() }
}

function Wait-FixtureState([scriptblock] $Check, [string] $Failure, [int] $TimeoutMs = 5000) {
    $deadline = [DateTime]::UtcNow.AddMilliseconds($TimeoutMs)
    do {
        if (& $Check) { return }
        Start-Sleep -Milliseconds 25
    } while ([DateTime]::UtcNow -lt $deadline)
    throw $Failure
}

function Invoke-QueueSmoke([string] $Path) {
    $fixture = Start-BackupFixture $Path 'queue' 0 $true
    $server = $fixture.process
    $directory = $fixture.directory.FullName
    $store = Join-Path $directory 'store'
    $log = Join-Path $directory 'log.log'
    $first = $null
    $second = $null
    $reader = $null
    try {
        New-Item -ItemType Directory -Path $store -Force | Out-Null
        $first = Connect-Fixture $fixture.writePort $server $directory
        $stream = $first.GetStream()
        Identify-Egs $stream
        [IO.File]::WriteAllBytes("$store/locked.bin", [byte[]]@(1))
        $lock = [IO.File]::Open("$store/locked.bin", [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
        try {
            Send-Message $stream 1 append_file { param($out) Write-Text $out 'locked.bin'; $out.Write([byte]2) }
            Send-Message $stream 2 save_file { param($out) Write-Text $out 'after-retry.bin'; $out.Write([byte]3) }
            Wait-FixtureState { Test-LogMessage $log "RETRY:WRITE: file 'locked.bin'" } 'No replacement retry was observed' 2500
            if (Test-Path -LiteralPath "$store/after-retry.bin") { throw 'A later write overtook a retry' }
        } finally { $lock.Dispose() }
        Send-Message $stream 3 load_file { param($out) $out.Write([uint32]1); Write-Text $out 'locked.bin' }
        Send-Message $stream 4 load_file { param($out) $out.Write([uint32]2); Write-Text $out 'after-retry.bin' }
        if ((Receive-File $stream 1).hex -cne '0102' -or (Receive-File $stream 2).hex -cne '03') {
            throw 'The retry did not complete in order or appended more than once'
        }

        $barrier = Join-Path $store 'blocked.bin'
        New-Item -ItemType Directory -Path $barrier | Out-Null
        Send-Message $stream 5 save_file { param($out) Write-Text $out 'blocked.bin'; $out.Write([byte]4) }
        $stall = Get-StallNotice $stream
        if (!$stall.stalled -or $stall.reason -cnotmatch 'MAJOR_FAILURE:WRITE.*blocked[.]bin') {
            throw "Unexpected major failure notice: $($stall.reason)"
        }
        Send-Message $stream 6 save_file { param($out) Write-Text $out 'after-stall.bin'; $out.Write([byte]5) }
        Send-Message $stream 7 BS_PING {}
        (Receive-Message $stream 'BS_PONG').Dispose()
        if (Test-Path -LiteralPath "$store/after-stall.bin") { throw 'A write ran during a stall' }
        $second = Connect-Fixture $fixture.writePort $server $directory
        $late = $second.GetStream()
        Identify-Egs $late
        $replay = Get-StallNotice $late
        if (!$replay.stalled -or $replay.reason -cne $stall.reason) { throw 'A late EGS did not receive the current stall reason' }

        $reader = Connect-Fixture $fixture.readPort $server $directory
        $read = $reader.GetStream()
        Send-Message $read 0 load_file { param($out) $out.Write([uint32]19); Write-Text $out 'disconnected-reader.bin' }
        if (!(Get-ReadMode $read 1)) { throw 'The independent read-mode gate changed during a stall' }
        $reader.Dispose()
        $reader = $null
        [IO.Directory]::Delete($barrier)
        $server.StandardInput.WriteLine('resumeShard')
        foreach ($peer in $stream,$late) {
            $resume = Get-StallNotice $peer
            if ($resume.stalled -or $resume.reason -cne 'MANUAL BS RESUME') { throw 'Wrong resume notice' }
        }
        Send-Message $stream 8 load_file { param($out) $out.Write([uint32]3); Write-Text $out 'blocked.bin' }
        Send-Message $stream 9 load_file { param($out) $out.Write([uint32]4); Write-Text $out 'after-stall.bin' }
        if ((Receive-File $stream 3).hex -cne '04' -or (Receive-File $stream 4).hex -cne '05') {
            throw 'Resume did not process the retained requests'
        }

        $server.StandardInput.WriteLine('stallShard')
        foreach ($peer in $stream,$late) {
            $manual = Get-StallNotice $peer
            if (!$manual.stalled -or $manual.reason -cne 'MANUAL BS STALL') { throw 'Wrong operator stall notice' }
        }
        Send-Message $stream 10 save_file { param($out) Write-Text $out 'discard.bin'; $out.Write([byte]6) }
        Send-Message $stream 11 save_file { param($out) Write-Text $out 'kept.bin'; $out.Write([byte]7) }
        Send-Message $stream 12 BS_PING {}
        (Receive-Message $stream 'BS_PONG').Dispose()
        $server.StandardInput.WriteLine('displayFileAccesses')
        $queuedAccess = '(?m)^\s*\d+\s+([0-9A-Fa-f]+)\s+\d+\s+discard[.]bin\s*$'
        Wait-FixtureState { (Get-Content -Raw -LiteralPath $log) -match $queuedAccess } 'The stalled request was not listed'
        $address = [regex]::Match((Get-Content -Raw -LiteralPath $log), $queuedAccess).Groups[1].Value
        $server.StandardInput.WriteLine("removeFileAccess $address")
        $server.StandardInput.WriteLine('resumeShard')
        foreach ($peer in $stream,$late) {
            $resume = Get-StallNotice $peer
            if ($resume.stalled -or $resume.reason -cne 'MANUAL BS RESUME') { throw 'Wrong operator resume notice' }
        }
        Send-Message $stream 13 load_file { param($out) $out.Write([uint32]5); Write-Text $out 'kept.bin' }
        if ((Receive-File $stream 5).hex -cne '07' -or (Test-Path -LiteralPath "$store/discard.bin")) {
            throw 'The operator removal did not discard only the selected request'
        }
        Write-Output 'Backup retries and stalls preserved queue order, EGS notices, and operator commands.'
    } catch {
        throw "Backup queue fixture failed. Logs in ${directory}: $_"
    } finally {
        if ($reader) { $reader.Dispose() }
        if ($second) { $second.Dispose() }
        if ($first) { $first.Dispose() }
        if (!$server.HasExited) { Stop-Process -Id $server.Id }
        $server.Dispose()
    }
}

function Invoke-BackupSmoke([string] $Path, [string] $Label) {
    $fixture = Start-BackupFixture $Path $Label
    $directory = $fixture.directory
    $server = $fixture.process
    $client = $null
    $reader = $null
    $follower = $null
    $followerReader = $null
    try {
        $reader = Connect-Fixture $fixture.readPort $server $directory.FullName
        $client = Connect-Fixture $fixture.writePort $server $directory.FullName
        $stream = $client.GetStream()
        Send-Message $stream 0 UN_SIDENT {
            param($out)
            Write-Text $out 'BackupPortTest'
            $out.Write([uint16]0)
            $out.Write([byte]0)
            $out.Write($true)
        }
        $file = '/./shard/characters/account_1_0.bin'
        $store = Join-Path $directory.FullName 'store/shard/characters'
        Send-Message $stream 1 save_file { param($out) Write-Text $out $file; $out.Write([byte[]]@(1,0,255)) }
        Send-Message $stream 2 append_file { param($out) Write-Text $out $file; $out.Write([byte[]]@(2,3)) }
        Send-Message $stream 3 load_file { param($out) $out.Write([uint32]3); Write-Text $out $file }
        $load = Receive-File $stream 3
        if ($load.name -cne $file -or $load.hex -cne '0100FF0203') { throw 'Save/append round trip diverged' }

        Send-Message $stream 4 save_file { param($out) Write-Text $out $file }
        Send-Message $stream 5 load_file { param($out) $out.Write([uint32]5); Write-Text $out $file }
        $afterEmpty = Receive-File $stream 5
        if ($afterEmpty.hex -cne $load.hex) { throw 'An empty save changed the file' }

        $read = $reader.GetStream()
        Send-Message $read 0 load_file { param($out) $out.Write([uint32]7); Write-Text $out $file }
        $sync = Receive-File $read 7
        if ($sync.hex -cne $load.hex) { throw 'Synchronous read returned different data' }

        Send-Message $stream 6 DELETE_FILE { param($out) Write-Text $out $file }
        Send-Message $stream 7 load_file { param($out) $out.Write([uint32]8); Write-Text $out $file }
        $missing = Receive-File $stream 8
        $archive = [Convert]::ToHexString([IO.File]::ReadAllBytes((Join-Path $store 'delete.0000.account_1_0.bin')))
        if ($missing.name -cne '' -or $missing.size -ne 0 -or $archive -cne $load.hex) { throw 'Archived delete diverged' }

        $temporary = 'shard/characters/temp.bin'
        Send-Message $stream 8 save_file { param($out) Write-Text $out $temporary; $out.Write([byte]42) }
        Send-Message $stream 9 DELETE_FILE_NO_BACKUP { param($out) Write-Text $out $temporary }
        Send-Message $stream 10 load_file { param($out) $out.Write([uint32]9); Write-Text $out $temporary }
        $deleted = Receive-File $stream 9
        if ($deleted.size -ne 0 -or (Test-Path -LiteralPath (Join-Path $store 'delete.0000.temp.bin'))) {
            throw 'Delete without archive diverged'
        }
        $classes = New-Item -ItemType Directory -Path (Join-Path $directory.FullName 'store/classes')
        $baseDate = [DateTime]::new(2022, 1, 1, 0, 0, 0, [DateTimeKind]::Utc)
        foreach ($sample in @(@('save-a.bin', 1), @('save-z.bin', 2), @('other.bin', 3), @('other.log', 4))) {
            $sampleFile = Join-Path $classes.FullName $sample[0]
            [IO.File]::WriteAllBytes($sampleFile, [byte[]]::new($sample[1]))
            [IO.File]::SetLastWriteTimeUtc($sampleFile, $baseDate.AddSeconds($sample[1]))
        }
        $exact = Get-FileClass $stream 11 $false
        $wildcard = Get-FileClass $read 1 $true
        $expected = 'classes/save-z.bin,1640995202,2|classes/save-a.bin,1640995201,1|classes/other.bin,1640995203,3'
        if (($exact -join '|') -cne $expected -or ($wildcard -join '|') -cne $expected) {
            throw "Unexpected file-class results. Exact $exact. Wildcard $wildcard"
        }
        if (-not (Get-ReadMode $read 2)) { throw 'The master must permit reads' }
        Send-Message $stream 12 BS_PING {}
        $pong = Receive-Message $stream 'BS_PONG'
        $pong.Dispose()

        $follower = Start-BackupFixture $Path "$Label-follower" $fixture.writePort
        $followerReader = Connect-Fixture $follower.readPort $follower.process $follower.directory.FullName
        $followerStream = $followerReader.GetStream()
        if (Get-ReadMode $followerStream 0) { throw 'Follower started with reads enabled' }
        $followerLog = Join-Path $follower.directory.FullName 'log.log'
        $deadline = [DateTime]::UtcNow.AddSeconds(5)
        do {
            $connected = Test-LogMessage $followerLog 'SLAVE BS: Master BS is up.'
            if ($connected) { break }
            Start-Sleep -Milliseconds 50
        } while ([DateTime]::UtcNow -lt $deadline)
        if (-not $connected) { throw "Follower did not connect. Logs in $($follower.directory)" }
        Stop-Process -Id $server.Id
        [uint32]$sequence = 1
        $deadline = [DateTime]::UtcNow.AddSeconds(5)
        do {
            $promoted = Get-ReadMode $followerStream ($sequence++)
            if ($promoted) { break }
            Start-Sleep -Milliseconds 50
        } while ([DateTime]::UtcNow -lt $deadline)
        if (-not $promoted) { throw "Follower did not enable reads after disconnect. Logs in $($follower.directory)" }

        return @{ load = $load.hex; empty = $afterEmpty.hex; sync = $sync.hex; archive = $archive
            deleted = $deleted.size; fileClass = $wildcard -join '|'; clearToReadAfterDisconnect = $promoted }
    } catch {
        throw "Backup smoke test failed for $Label. Logs in ${directory}: $_"
    } finally {
        if ($client) { $client.Dispose() }
        if ($reader) { $reader.Dispose() }
        if ($followerReader) { $followerReader.Dispose() }
        if ($follower) {
            if (-not $follower.process.HasExited) { Stop-Process -Id $follower.process.Id }
            $follower.process.Dispose()
        }
        if (-not $server.HasExited) { Stop-Process -Id $server.Id }
        $server.Dispose()
    }
}

$native = (Resolve-Path -LiteralPath $NativeBin).Path
$SheetId = (Resolve-Path -LiteralPath $SheetId).Path
$originalPath = $env:Path
$env:Path = "$native;$env:Path"
try {
    $result = Invoke-BackupSmoke $Executable 'rust'
    if ($ReferenceExecutable) {
        $reference = Invoke-BackupSmoke $ReferenceExecutable 'cpp'
        foreach ($key in $result.Keys) {
            if ($result[$key] -cne $reference[$key]) { throw "Rust and C++ results diverged for $key" }
        }
        Write-Output 'Rust and C++ matched for backup I/O, file classes, and master/follower read modes.'
    } else {
        Write-Output 'Backup loopback smoke checks passed.'
    }
    Invoke-QueueSmoke $Executable
} finally { $env:Path = $originalPath }
