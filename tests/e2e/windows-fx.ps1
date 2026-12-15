# Test helper: sets or deletes one value of an output device's effect
# settings (MMDevices\Audio\Render\{guid}\FxProperties), which belong to
# TrustedInstaller and can only be written with the backup and restore
# privileges, the way Sounds Good itself writes them. For experiments in the
# end-to-end test; run as administrator.
#
# Usage: windows-fx.ps1 -Guid {...} -Name "{fmtid},pid" [-Text VALUE | -List VALUE | -Delete]

param(
    [Parameter(Mandatory)][string]$Guid,
    [Parameter(Mandatory)][string]$Name,
    [string]$Text,
    [string]$List,
    [switch]$Delete
)
$ErrorActionPreference = 'Stop'

Add-Type @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;

public static class Fx {
    [StructLayout(LayoutKind.Sequential, Pack = 4)]
    struct Privilege { public uint Count; public long Luid; public uint Attributes; }

    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool OpenProcessToken(IntPtr process, uint access, out IntPtr token);
    [DllImport("advapi32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    static extern bool LookupPrivilegeValue(string system, string name, out long luid);
    [DllImport("advapi32.dll", SetLastError = true)]
    static extern bool AdjustTokenPrivileges(IntPtr token, bool none, ref Privilege state, uint size, IntPtr old, IntPtr oldSize);
    [DllImport("kernel32.dll")]
    static extern IntPtr GetCurrentProcess();
    [DllImport("advapi32.dll", CharSet = CharSet.Unicode)]
    static extern int RegCreateKeyEx(UIntPtr root, string path, int reserved, string cls, uint options, int access, IntPtr security, out UIntPtr key, out int disposition);
    [DllImport("advapi32.dll", CharSet = CharSet.Unicode)]
    static extern int RegSetValueEx(UIntPtr key, string name, int reserved, int type, byte[] data, int size);
    [DllImport("advapi32.dll", CharSet = CharSet.Unicode)]
    static extern int RegDeleteValue(UIntPtr key, string name);
    [DllImport("advapi32.dll")]
    static extern int RegCloseKey(UIntPtr key);

    static void Enable(string name) {
        IntPtr token;
        if (!OpenProcessToken(GetCurrentProcess(), 0x28, out token)) throw new Win32Exception();
        var p = new Privilege { Count = 1, Attributes = 2 };
        if (!LookupPrivilegeValue(null, name, out p.Luid)) throw new Win32Exception();
        if (!AdjustTokenPrivileges(token, false, ref p, 0, IntPtr.Zero, IntPtr.Zero)) throw new Win32Exception();
        if (Marshal.GetLastWin32Error() != 0) throw new Win32Exception();
    }

    // type: 1 REG_SZ, 7 REG_MULTI_SZ; data null to delete.
    public static void Put(string path, string name, int type, string data) {
        Enable("SeBackupPrivilege");
        Enable("SeRestorePrivilege");
        UIntPtr key;
        int disposition;
        // HKEY_LOCAL_MACHINE, REG_OPTION_BACKUP_RESTORE
        int e = RegCreateKeyEx(new UIntPtr(0x80000002u), path, 0, null, 4, 0, IntPtr.Zero, out key, out disposition);
        if (e != 0) throw new Win32Exception(e);
        try {
            if (data == null) {
                e = RegDeleteValue(key, name);
                if (e != 0 && e != 2) throw new Win32Exception(e);
            } else {
                byte[] bytes = Encoding.Unicode.GetBytes(data + (type == 7 ? "\0\0" : "\0"));
                e = RegSetValueEx(key, name, 0, type, bytes, bytes.Length);
                if (e != 0) throw new Win32Exception(e);
            }
        } finally {
            RegCloseKey(key);
        }
    }
}
'@

$path = "SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render\$Guid\FxProperties"
if ($Delete) {
    [Fx]::Put($path, $Name, 1, $null)
} elseif ($PSBoundParameters.ContainsKey('List')) {
    [Fx]::Put($path, $Name, 7, $List)
} else {
    [Fx]::Put($path, $Name, 1, $Text)
}
