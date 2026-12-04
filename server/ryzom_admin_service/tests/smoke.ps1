param(
    [Parameter(Mandatory)] [string] $Executable,
    [Parameter(Mandatory)] [string] $NativeBin,
    [string] $ReferenceExecutable,
    [string] $ScratchDirectory = "build/smoke"
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Read-Bytes($Stream, [int] $Count) {
    $buffer = [byte[]]::new($Count)
    $Stream.ReadExactly($buffer, 0, $Count)
    return ,$buffer
}

function Read-NelString($Reader) {
    $count = $Reader.ReadInt32()
    if ($count -lt 0 -or $count -gt 1000000) { throw "Invalid NeL string length $count" }
    return [Text.Encoding]::UTF8.GetString((Read-Bytes $Reader.BaseStream $count))
}

function Invoke-WebRequestFrame($Stream, [uint32] $Sequence, [string] $Name, [string[]] $Strings = @()) {
    $request = [IO.MemoryStream]::new()
    $writer = [IO.BinaryWriter]::new($request)
    try {
        $writer.Write($Sequence)
        $writer.Write([byte]0)
        foreach ($text in @($Name) + $Strings) {
            $bytes = [Text.Encoding]::UTF8.GetBytes($text)
            $writer.Write([int]$bytes.Length)
            $writer.Write($bytes)
        }
        $frame = $request.ToArray()
    } finally { $writer.Dispose() }
    $length = [BitConverter]::GetBytes([Net.IPAddress]::HostToNetworkOrder([int]$frame.Length))
    $Stream.Write($length)
    $Stream.Write($frame)
    $replyLength = [Net.IPAddress]::NetworkToHostOrder([BitConverter]::ToInt32((Read-Bytes $Stream 4)))
    if ($replyLength -lt 9 -or $replyLength -gt 1000000) { throw "Invalid NeL frame length $replyLength" }
    $reply = [IO.BinaryReader]::new([IO.MemoryStream]::new((Read-Bytes $Stream $replyLength)))
    [void]$reply.ReadUInt32()
    [void]$reply.ReadByte()
    return $reply
}

function Read-VectorResponse($Stream, [uint32] $Sequence, [string] $Message, [string[]] $Strings = @()) {
    $reply = Invoke-WebRequestFrame $Stream $Sequence $Message $Strings
    try {
        if ((Read-NelString $reply) -cne "R_$Message") { throw "Unexpected reply for $Message" }
        $count = $reply.ReadInt32()
        if ($count -lt 0 -or $count -gt 10000) { throw "Invalid NeL row count $count" }
        $rows = [Collections.Generic.List[string]]::new()
        for ($i = 0; $i -lt $count; $i++) { $rows.Add((Read-NelString $reply)) }
        return ,$rows.ToArray()
    } finally { $reply.Dispose() }
}

function Read-CommandResponse($Stream, [uint32] $Sequence, [string] $Message, [string[]] $Strings) {
    $reply = Invoke-WebRequestFrame $Stream $Sequence $Message $Strings
    try {
        return ,@((Read-NelString $reply), (Read-NelString $reply), (Read-NelString $reply))
    } finally { $reply.Dispose() }
}

function Wait-ForRunnerControl([string] $Path, [string] $Expected) {
    $deadline = [DateTime]::UtcNow.AddSeconds(5)
    do {
        if ([IO.File]::Exists($Path) -and [IO.File]::ReadAllText($Path) -ceq $Expected) {
            return $Expected
        }
        Start-Sleep -Milliseconds 50
    } while ([DateTime]::UtcNow -lt $deadline)
    throw "Expected $Expected in $Path"
}

function Invoke-Smoke([string] $Path, [string] $Label) {
    $exe = (Resolve-Path -LiteralPath $Path).Path
    $directory = New-Item -ItemType Directory -Path (Join-Path $ScratchDirectory "$Label-$([guid]::NewGuid())")
    $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
    $listener.Start()
    $port = $listener.LocalEndpoint.Port
    $listener.Stop()

    $config = @"
DontUseNS = 1;
DontUseAES = 1;
BindAddress = "127.0.0.1";
WindowStyle = "NONE";
SaveFilesDirectory = ".";
RRDVarPath = "graphs";
RRDToolPath = "rrdtool";
AESLauncherDir = "runner files";
StartCommands = {
    "moduleManager.createModule AdminService as webPort=$port",
    "moduleManager.createModule StandardGateway gw",
    "moduleManager.createModule AdminExecutorService aes",
    "as.plug gw",
    "aes.plug gw",
    "aes.addRegisteredService sample_service observed"
};
"@
    [IO.File]::WriteAllText((Join-Path $directory.FullName 'ras_smoke.cfg'), $config)
    $ordersFile = Join-Path $directory.FullName 'as_state.txt'
    $initial = "ShardOrders observed so_autostart_off`nShardOrders sample so_autostart_off"
    $expected = "ShardOrders observed so_autostart_off`nShardOrders sample so_autostart_on"
    [IO.File]::WriteAllText($ordersFile, "$initial`n")
    [IO.File]::WriteAllText((Join-Path $directory.FullName 'aes_state.txt'), "ShardOrders observed so_autostart_off`nServiceState sample_service ro_deactivated`n")
    $arguments = '-A.', '-C.', '-L.', '-W.', '--adminname=ignored', '--fulladminname=ras_smoke', '--shortadminname=RST', '--nobreak'
    $server = Start-Process -FilePath $exe -WorkingDirectory $directory.FullName -WindowStyle Hidden -PassThru -ArgumentList $arguments
    $client = [Net.Sockets.TcpClient]::new()
    try {
        $deadline = [DateTime]::UtcNow.AddSeconds(12)
        while (-not $client.Connected -and [DateTime]::UtcNow -lt $deadline) {
            if ($server.HasExited) { throw "Service exited with $($server.ExitCode). Logs in $directory" }
            try { $client.Connect([Net.IPAddress]::Loopback, $port) }
            catch [Net.Sockets.SocketException] { Start-Sleep -Milliseconds 100 }
        }
        if (-not $client.Connected) { throw "Service never opened its test port. Logs in $directory" }
        $stream = $client.GetStream()
        $stream.ReadTimeout = 4000
        $stream.WriteTimeout = 4000
        $before = Read-VectorResponse $stream 0 GSO
        [uint32]$sequence = 1
        $deadline = [DateTime]::UtcNow.AddSeconds(4)
        do {
            $states = Read-VectorResponse $stream ($sequence++) GS
            if ($states.Count -eq 1) { break }
            Start-Sleep -Milliseconds 50
        } while ([DateTime]::UtcNow -lt $deadline)
        $stableState = if ($states.Count -eq 1) {
            ($states[0].Split("`t") | Select-Object -First 5) -join "`t"
        } else { '' }
        $graph = Read-VectorResponse $stream ($sequence++) GHRGI @('missing.metric')
        $unknown = Read-CommandResponse $stream ($sequence++) SCMD @('missing', 'displayVersion')
        $routed = Read-CommandResponse $stream ($sequence++) SCMD @('sample_service', 'displayVersion')
        $orderReply = Read-CommandResponse $stream ($sequence++) GCMD @('setShardStartMode sample on')
        if ($orderReply[0] -cne 'CMDR') { throw 'Unexpected shard order command response' }
        $after = Read-VectorResponse $stream ($sequence++) GSO
        $deadline = [DateTime]::UtcNow.AddSeconds(4)
        do {
            $persisted = [IO.File]::ReadAllText($ordersFile).Replace("`r`n", "`n").Trim()
            if ($persisted -ceq $expected) { break }
            Start-Sleep -Milliseconds 50
        } while ([DateTime]::UtcNow -lt $deadline)
        $result = @{
            before = $before; after = $after; state = $stableState
            graph = $graph; unknown = $unknown; routed = $routed; persisted = $persisted
        }
        if ($before.Count -ne 2 -or $before[1] -cne "ShardName=sample`tOrders=so_autostart_off" -or
            $after.Count -ne 2 -or $after[1] -cne "ShardName=sample`tOrders=so_autostart_on" -or
            $stableState -cnotmatch 'ShardName=observed\t.*\tAliasName=sample_service\tRunningOrders=ro_(de)?activated' -or
            $graph.Count -ne 0 -or
            ($unknown -join '|') -cne 'CMDR|missing|ERROR : AS : unknown service alias' -or
            ($routed -join '|') -cne 'CMDR|sample_service|ERROR AES : unknown service' -or
            $persisted -cne $expected) {
            throw "Unexpected responses in $Label. Logs in ${directory}: $($result | ConvertTo-Json -Compress)"
        }

        # Simulate the runner with files only. The test service has no process or PID.
        $runner = Join-Path $directory.FullName 'runner files/sample_service'
        $control = Join-Path $runner 'sample_service.launch_ctrl'
        $activated = Read-CommandResponse $stream ($sequence++) CCMD @('sample_service', 'activateService')
        if ($activated[0] -cne 'CMDR' -or $activated[2] -cnotmatch "Service 'sample_service' activated") {
            throw "Could not activate the test service. Logs in $directory"
        }
        $null = Read-CommandResponse $stream ($sequence++) GCMD @('setShardStartMode observed on')
        $result.launch = Wait-ForRunnerControl $control 'LAUNCH'
        [IO.File]::WriteAllText((Join-Path $runner 'sample_service.state'), 'RUNNING')
        [IO.File]::WriteAllText((Join-Path $runner 'sample_service.start_count'), " +9`r`n")
        $deadline = [DateTime]::UtcNow.AddSeconds(5)
        do {
            $runnerRows = Read-VectorResponse $stream ($sequence++) GS
            $runnerStatus = $runnerRows -join ''
            if ($runnerStatus -cmatch 'RunningState=rs_running' -and $runnerStatus -cmatch 'StartCounter=9 9 9') { break }
            Start-Sleep -Milliseconds 50
        } while ([DateTime]::UtcNow -lt $deadline)
        if ($runnerStatus -cnotmatch 'RunningState=rs_running' -or $runnerStatus -cnotmatch 'StartCounter=9 9 9') {
            throw "Missing runner state or counter for $Label. Logs in ${directory}: $runnerStatus"
        }
        $result.runner = 'rs_running, 9 9 9'
        $deactivated = Read-CommandResponse $stream ($sequence++) CCMD @('sample_service', 'deactivateService')
        if ($deactivated[0] -cne 'CMDR' -or $deactivated[2] -cnotmatch "Service 'sample_service' deactivated") {
            throw "Could not deactivate the test service. Logs in $directory"
        }
        $result.stop = Wait-ForRunnerControl $control 'STOP'
        $executorOrders = Join-Path $directory.FullName 'aes_state.txt'
        $deadline = [DateTime]::UtcNow.AddSeconds(5)
        do {
            $savedOrders = [IO.File]::ReadAllText($executorOrders)
            if ($savedOrders -cmatch 'ServiceState sample_service ro_deactivated') { break }
            Start-Sleep -Milliseconds 50
        } while ([DateTime]::UtcNow -lt $deadline)
        if ($savedOrders -cnotmatch 'ShardOrders observed so_autostart_on' -or
            $savedOrders -cnotmatch 'ServiceState sample_service ro_deactivated') {
            throw "Executor orders were not persisted for $Label. Logs in $directory"
        }
        $result.executorOrders = $savedOrders.Replace("`r`n", "`n").Trim()
        return $result
    } finally {
        $client.Dispose()
        if (-not $server.HasExited) { Stop-Process -Id $server.Id }
        $server.Dispose()
    }
}

$native = (Resolve-Path -LiteralPath $NativeBin).Path
$originalPath = $env:Path
$env:Path = "$native;$env:Path"
try {
    $result = Invoke-Smoke $Executable 'rust'
    if ($ReferenceExecutable) {
        $reference = Invoke-Smoke $ReferenceExecutable 'cpp'
        foreach ($key in $result.Keys) {
            if ((ConvertTo-Json -InputObject $result[$key] -Compress) -cne
                (ConvertTo-Json -InputObject $reference[$key] -Compress)) {
                throw "Rust and C++ results diverged for $key"
            }
        }
        Write-Output 'Rust and C++ matched for all loopback smoke checks.'
    } else {
        Write-Output 'Rust loopback smoke checks passed.'
    }
} finally { $env:Path = $originalPath }
