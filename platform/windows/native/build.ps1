# Builds the Windows interface: <Out>\rustradar_native.dll (Host.cpp) with the parts of the Windows
# App SDK it runs on beside it, so nothing has to be installed on the user's machine. Goes beside
# rustradar.exe as the folder `winui`.
#   platform\windows\native\build.ps1 -Out target\winui [-Pictures]   (-Pictures: see Host.cpp's rehearse)
param([Parameter(Mandatory)][string]$Out, [switch]$Pictures)
$ErrorActionPreference = "Stop"
$PSNativeCommandUseErrorActionPreference = $true

$sdk = "2.7.2"
$packages = @{
    "Microsoft.WindowsAppSDK.WinUI"                  = $sdk
    "Microsoft.WindowsAppSDK.Foundation"             = $sdk
    "Microsoft.WindowsAppSDK.InteractiveExperiences" = $sdk
    "Microsoft.Web.WebView2"                         = "1.0.3719.77"
    "Microsoft.Windows.CppWinRT"                     = "2.0.250303.1"
}
$work = Join-Path ([IO.Path]::GetTempPath()) "rustradar-winui"
New-Item -ItemType Directory -Force $work, $Out | Out-Null
$Out = (Resolve-Path $Out).Path
$at = @{}
foreach ($name in $packages.Keys) {
    $version = $packages[$name]
    $at[$name] = Join-Path $work "$name.$version"
    if (-not (Test-Path $at[$name])) {
        $id = $name.ToLower()
        Invoke-WebRequest "https://api.nuget.org/v3-flatcontainer/$id/$version/$id.$version.nupkg" -OutFile "$($at[$name]).zip"
        Expand-Archive "$($at[$name]).zip" $at[$name]
    }
}
$parts = $at["Microsoft.WindowsAppSDK.WinUI"], $at["Microsoft.WindowsAppSDK.Foundation"], $at["Microsoft.WindowsAppSDK.InteractiveExperiences"]

# The C++ headers of Windows' and WinUI's classes
$headers = Join-Path $work "headers"
if (-not (Test-Path "$headers\winrt\Microsoft.UI.Xaml.h")) {
    & "$($at['Microsoft.Windows.CppWinRT'])\bin\cppwinrt.exe" -in sdk `
        -in "$($parts[0])\metadata" -in "$($parts[1])\metadata" -in "$($parts[2])\metadata\10.0.18362.0" `
        -in "$($at['Microsoft.Web.WebView2'])\lib\Microsoft.Web.WebView2.Core.winmd" -out $headers
}

# The library, its C runtime linked in (as rustradar.exe's)
$vs = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
$defines = if ($Pictures) { "/DDEBUG /Zi /Fd`"$Out\rustradar_native.pdb`"" } else { "" }
$compile = "cl /nologo /std:c++20 /EHsc /O1 /MT /LD /utf-8 /bigobj /permissive- /DNOMINMAX /DUNICODE $defines" +
    " /I`"$headers`" /I`"$($parts[2])\include`" /I`"$($parts[0])\include`" `"$PSScriptRoot\Host.cpp`" /Fo`"$work\\`" /Fe`"$Out\rustradar_native.dll`"" +
    " /link /IMPLIB:`"$work\rustradar_native.lib`" user32.lib gdi32.lib comctl32.lib CoreMessaging.lib windowsapp.lib `"$($parts[2])\lib\native\x64\Microsoft.UI.Dispatching.lib`""
cmd /c "`"$vs\VC\Auxiliary\Build\vcvars64.bat`" >nul && $compile"
Remove-Item "$Out\*.exp" -ErrorAction Ignore

# What it runs on, without the parts the app does not use and the other languages' texts
$unused = "DeploymentAgent.exe", "RestartAgent.exe", "PushNotificationsLongRunningTask.ProxyStub.dll", "Microsoft.UI.Designer.dll"
foreach ($part in $parts) {
    $native = "$part\runtimes-framework\win-x64\native"
    Get-ChildItem $native -Recurse -File | Where-Object { $_.Name -notin $unused -and $_.Extension -ne ".pri" -and ($_.Extension -ne ".mui" -or $_.Directory.Name -eq "en-us") } | ForEach-Object {
        $to = Join-Path $Out ([IO.Path]::GetRelativePath($native, $_.FullName))
        New-Item -ItemType Directory -Force (Split-Path $to) | Out-Null
        Copy-Item $_.FullName $to
    }
    Copy-Item "$part\license.txt" "$Out\$(Split-Path $part -Leaf).license.txt"
}

# Where its classes are (Microsoft.WindowsAppSDK.SelfContained.targets writes the same for MSBuild)
$xml = "<?xml version='1.0' encoding='utf-8' standalone='yes'?>`n<assembly manifestVersion='1.0' xmlns:asmv3='urn:schemas-microsoft-com:asm.v3' xmlns:winrtv1='urn:schemas-microsoft-com:winrt.v1' xmlns='urn:schemas-microsoft-com:asm.v1'>`n"
foreach ($part in $parts) {
    [xml]$fragment = Get-Content "$part\runtimes-framework\package.appxfragment"
    foreach ($extension in $fragment.Fragment.Extensions.Extension) {
        if ($server = $extension.InProcessServer) {
            if (-not (Test-Path "$Out\$($server.Path)")) { continue }
            $xml += "  <asmv3:file name='$($server.Path)'>`n"
            foreach ($class in $server.ActivatableClass) { $xml += "    <winrtv1:activatableClass name='$($class.ActivatableClassId)' threadingModel='both'/>`n" }
            $xml += "  </asmv3:file>`n"
        }
        if ($stub = $extension.ProxyStub) {
            if (-not (Test-Path "$Out\$($stub.Path)")) { continue }
            $xml += "  <asmv3:file name='$($stub.Path)'>`n    <asmv3:comClass clsid='{$($stub.ClassId)}'/>`n"
            foreach ($i in $stub.Interface) { $xml += "    <asmv3:comInterfaceProxyStub name='$($i.Name)' iid='{$($i.InterfaceId)}'/>`n" }
            $xml += "  </asmv3:file>`n"
        }
    }
}
[IO.File]::WriteAllText("$Out\winui.manifest", "$xml</assembly>`n")

# Its resources in one file, as an app has them
$pri = Join-Path $work "pri"
New-Item -ItemType Directory -Force $pri | Out-Null
($parts | ForEach-Object { (Get-ChildItem "$_\runtimes-framework\win-x64\native" -Filter *.pri).FullName }) | Set-Content "$pri\pri.resfiles"
@"
<?xml version="1.0" encoding="utf-8"?>
<resources targetOsVersion="10.0.0" majorVersion="1">
  <index root="\" startIndexAt="pri.resfiles">
    <default><qualifier name="Language" value="en-US"/><qualifier name="Contrast" value="standard"/><qualifier name="Scale" value="200"/><qualifier name="HomeRegion" value="001"/><qualifier name="TargetSize" value="256"/><qualifier name="LayoutDirection" value="LTR"/><qualifier name="DXFeatureLevel" value="DX9"/><qualifier name="Configuration" value=""/><qualifier name="AlternateForm" value=""/></default>
    <indexer-config type="PRI"/>
    <indexer-config type="RESFILES" qualifierDelimiter="."/>
  </index>
</resources>
"@ | Set-Content "$pri\config.xml"
$makepri = (Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\makepri.exe" | Sort-Object FullName | Select-Object -Last 1).FullName
& $makepri new /pr $pri /cf "$pri\config.xml" /of "$Out\resources.pri" /in RustRadar /o

"{0:N1} MB in {1}" -f ((Get-ChildItem $Out -Recurse -File | Measure-Object Length -Sum).Sum / 1MB), $Out
