Add-Type -Namespace W -Name U -MemberDefinition '[DllImport("user32.dll")] public static extern bool SystemParametersInfo(uint a, uint b, IntPtr c, uint d);'
[W.U]::SystemParametersInfo(0x1043, 0, [IntPtr]1, 3)
