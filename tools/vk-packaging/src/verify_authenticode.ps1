$ErrorActionPreference = 'Stop'
$signature = Microsoft.PowerShell.Security\Get-AuthenticodeSignature -LiteralPath $env:VK_SIGN_CHECK_PATH
$digest = ''
if ($null -ne $signature.SignerCertificate) {
  $sha = [System.Security.Cryptography.SHA256]::Create()
  try {
    $digest = [BitConverter]::ToString($sha.ComputeHash($signature.SignerCertificate.GetRawCertData())).Replace('-','').ToLowerInvariant()
  } finally {
    $sha.Dispose()
  }
}
[pscustomobject]@{
  status = [string]$signature.Status
  kind = [string]$signature.SignatureType
  certificate_sha256 = $digest
} | Microsoft.PowerShell.Utility\ConvertTo-Json -Compress
