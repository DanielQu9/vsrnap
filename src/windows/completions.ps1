Register-ArgumentCompleter -Native -CommandName vsrnap, vsrnap.exe -ScriptBlock {
    param([string]$wordToComplete, $commandAst, $cursorPosition)

    $start = $cursorPosition - $wordToComplete.Length
    $previous = $commandAst.CommandElements |
        Where-Object { $_.Extent.EndOffset -le $start } |
        Select-Object -Last 1

    $choices = switch -CaseSensitive ($previous.Extent.Text) {
        '--set-vsr' { 'off', '1', '2', '3', '4', 'auto' }
        '--completions' { 'powershell' }
        default {
            '-h', '--help', '--check', '--stop', '--dry-run', '--set-vsr',
            '--high', '--low', '--high-ms', '--low-ms', '--interval-ms',
            '--allowlist', '--completions'
        }
    }

    foreach ($choice in $choices) {
        if ($choice.StartsWith($wordToComplete, [StringComparison]::OrdinalIgnoreCase)) {
            [System.Management.Automation.CompletionResult]::new(
                $choice, $choice, 'ParameterValue', $choice
            )
        }
    }
}
