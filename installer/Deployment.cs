using Microsoft.Win32;
using System;
using System.Collections.Generic;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Reflection;
using System.Security.Cryptography;
using System.Threading;

internal static class Deployment
{
    const string Key = @"Software\Microsoft\Windows\CurrentVersion\Uninstall\CodexAegis";
    const string Guard = @"Local\CodexFingerprintGuard_Singleton_V1";
    internal const string App = "CodexAegis.exe";
    internal const string Uninstaller = "Uninstall.exe";
    internal static readonly string VersionText = Assembly.GetExecutingAssembly()
        .GetCustomAttribute<AssemblyInformationalVersionAttribute>().InformationalVersion;
    internal static readonly string Local = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
    internal static readonly string DefaultDir = Path.Combine(Local, "Codex Aegis");
    internal static readonly string Installed = Read("InstallLocation");
    internal static readonly bool Desktop = Installed == null || Read("DesktopShortcut") == "1";
    static readonly string[] Files = { App, Uninstaller };

    static string Read(string name)
    {
#if INSTALLER_CHECKS
        return null; // 窗口测试不读取本机安装记录。
#else
        using (RegistryKey reg = Registry.CurrentUser.OpenSubKey(Key))
            return reg == null ? null : reg.GetValue(name) as string;
#endif
    }

    internal static bool IsUpgrade(string previous, string current)
    {
        Version old;
        return Version.TryParse(previous, out old) && old < new Version(current);
    }

    static void Register(string dir, string version, bool desktop, string previous = null)
    {
        using (RegistryKey reg = Registry.CurrentUser.CreateSubKey(Key))
        {
            reg.SetValue("DisplayName", "Codex Aegis");
            reg.SetValue("DisplayVersion", version);
            reg.SetValue("InstallLocation", dir);
            reg.SetValue("DisplayIcon", Path.Combine(dir, App));
            reg.SetValue("UninstallString", "\"" + Path.Combine(dir, Uninstaller) + "\"");
            reg.SetValue("DesktopShortcut", desktop ? "1" : "0");
            reg.SetValue("NoModify", 1);
            reg.SetValue("NoRepair", 1);
            // 只有跨版本升级才留下通知。首次安装、同版覆盖和回滚均清除标记。
            if (IsUpgrade(previous, version)) reg.SetValue("UpdatedFrom", previous);
            else reg.DeleteValue("UpdatedFrom", false);
        }
    }

    internal static string Location(string path, string previous)
    {
        if (String.IsNullOrWhiteSpace(path) || !System.Text.RegularExpressions.Regex.IsMatch(path, @"^[A-Za-z]:\\"))
            throw new IOException("请选择本地磁盘上的完整目录。");
        string dir = Path.GetFullPath(path).TrimEnd('\\');
        if (dir.Length <= 3 || dir.Length > 210 || new DriveInfo(dir.Substring(0, 1)).DriveType != DriveType.Fixed)
            throw new IOException("请选择本地磁盘上的子目录，路径不超过 210 个字符。");
        for (DirectoryInfo parent = new DirectoryInfo(dir); parent != null; parent = parent.Parent)
            if (parent.Exists && AegisData.Linked(parent.FullName)) throw new IOException("请选择非链接目录。");
        if (previous == null)
        {
            if (Directory.Exists(dir) && Directory.EnumerateFileSystemEntries(dir).Any())
                throw new IOException("为保护已有文件，请选择空目录或新建子目录。");
        }
        else if (!String.Equals(dir, previous, StringComparison.OrdinalIgnoreCase) ||
                 !File.Exists(Path.Combine(dir, Uninstaller)) ||
                 Files.Any(f => File.Exists(Path.Combine(dir,f)) && AegisData.Linked(Path.Combine(dir,f))))
            throw new IOException("安装目录或卸载程序异常，已停止操作。");
        return dir;
    }

    static void Shortcut(string dir, Environment.SpecialFolder folder, bool create)
    {
        string link = Path.Combine(Environment.GetFolderPath(folder), "Codex Aegis.lnk");
        if (!File.Exists(link) && !create) return;
        string target = Path.Combine(dir, App);
        dynamic shell = Activator.CreateInstance(Type.GetTypeFromProgID("WScript.Shell"));
        dynamic shortcut = shell.CreateShortcut(link);
        if (File.Exists(link) && !String.Equals((string)shortcut.TargetPath, target, StringComparison.OrdinalIgnoreCase)) return;
        if (!create) { File.Delete(link); return; }
        shortcut.TargetPath = target;
        shortcut.WorkingDirectory = dir;
        shortcut.IconLocation = target + ",0";
        shortcut.Save();
    }

    // 旧版从托盘退出前仍持有此句柄。只等待，不结束任何应用进程。
    static Mutex Exclusive(bool updating = false)
    {
        // 更新器可能先于旧进程结束而启动，留出最多约 20 秒等待资源释放。
        int attempts = updating ? 80 : 40;
        for (int i=0; i<attempts; ++i)
        {
            bool created;
            var handle = new Mutex(false, Guard, out created);
            if (created) return handle;
            handle.Dispose();
            Thread.Sleep(updating ? 250 : 100);
        }
        throw new IOException("请先从系统托盘彻底退出 Codex Aegis（含便携版），再重试。");
    }

    // 先将两个文件解压到暂存目录并核对原文件摘要，全部通过后才允许替换旧版本。
    internal static void Extract(string name, Stream target, Action<int,string> progress)
    {
        var source = Assembly.GetExecutingAssembly();
        using (var packed = source.GetManifestResourceStream(name))
        using (var checksum = source.GetManifestResourceStream(name + ".sha256"))
        {
            if (packed == null || packed.Length == 0 || checksum == null || checksum.Length != 64)
                throw new InvalidDataException("安装包缺少必要文件，请重新下载。");
            using (var expected = new StreamReader(checksum))
            using (var gzip = new GZipStream(packed, CompressionMode.Decompress))
            using (var hash = SHA256.Create())
            {
                var buffer = new byte[65536];
                int count, last = -1;
                while ((count = gzip.Read(buffer, 0, buffer.Length)) > 0)
                {
                    target.Write(buffer, 0, count);
                    hash.TransformBlock(buffer, 0, count, null, 0);
                    if (name != App) continue;
                    int percent = (int)(packed.Position * 70 / packed.Length);
                    if (percent == last) continue;
                    progress(percent, "正在写入应用文件");
                    last = percent;
                }
                hash.TransformFinalBlock(new byte[0], 0, 0);
                if (!String.Equals(BitConverter.ToString(hash.Hash).Replace("-", ""), expected.ReadToEnd(), StringComparison.OrdinalIgnoreCase))
                    throw new InvalidDataException("安装包文件校验失败，请重新下载。");
            }
        }
    }

    internal static void Install(string path, bool desktop, Action<int,string> progress, bool updating = false)
    {
        if (updating && Installed == null)
            throw new IOException("没有找到安装记录，请重新运行安装程序。");
        using (Exclusive(updating))
        using (var data = AegisData.Acquire(Local, updating))
        {
            string dir = Location(path, Installed);
            data.CheckInstallLocation(dir);
            if (!String.Equals(Read("InstallLocation"), Installed, StringComparison.OrdinalIgnoreCase))
                throw new IOException("安装记录已变化，请重新打开安装程序。");
            string old = Read("DisplayVersion");
            if (Installed != null && new Version(old) > new Version(VersionText))
                throw new IOException("已安装更高版本，不能降级。");
            Directory.CreateDirectory(dir);
            string stage = Path.Combine(dir, ".aegis-" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(stage);
            var replaced = new List<string>();
            bool registering = false;
            bool committed = false;
            try
            {
                foreach (string name in Files)
                {
                    using (var dst = new FileStream(Path.Combine(stage, name), FileMode.CreateNew))
                        Extract(name, dst, progress);
                }
                progress(75, updating ? "正在替换旧版本" : "正在安装 Codex Aegis");
                foreach (string name in Files)
                {
                    string dest = Path.Combine(dir, name), source = Path.Combine(stage, name);
                    if (Installed != null && File.Exists(dest)) File.Replace(source, dest, source+".old");
                    else File.Move(source, dest);
                    replaced.Add(name);
                }
                progress(90, updating ? "正在更新版本信息" : "正在注册应用和快捷方式");
                registering = true;
                Register(dir, VersionText, desktop, Installed == null ? null : old);
                // 沿用现有快捷方式，包括用户手动删除或调整过的快捷方式。
                if (!updating)
                {
                    Shortcut(dir, Environment.SpecialFolder.Programs, true);
                    Shortcut(dir, Environment.SpecialFolder.DesktopDirectory, desktop);
                }
                committed = true;
            }
            catch
            {
                foreach (string name in replaced)
                {
                    string backup = Path.Combine(stage, name+".old"), dest = Path.Combine(dir, name);
                    if (File.Exists(backup)) File.Replace(backup, dest, null);
                    else File.Delete(dest);
                }
                if (registering)
                {
                    if (Installed != null) Register(dir, old, Desktop);
                    else Registry.CurrentUser.DeleteSubKey(Key, false);
                    if (!updating)
                    {
                        Shortcut(dir, Environment.SpecialFolder.Programs, Installed != null);
                        Shortcut(dir, Environment.SpecialFolder.DesktopDirectory, Installed != null && Desktop);
                    }
                }
                throw;
            }
            finally
            {
                foreach (string name in Files)
                {
                    File.Delete(Path.Combine(stage, name));
                    if (committed) File.Delete(Path.Combine(stage, name+".old"));
                }
                AegisData.RemoveEmpty(stage);
            }
            progress(100, updating ? "更新完成，正在重启" : "安装完成");
        }
    }

    internal static void Remove(bool clear, bool clearMail, Action<int,string> progress)
    {
        using (Exclusive())
        using (var data = AegisData.Acquire(Local))
        {
            string dir = Location(Installed, Installed);
            if (clear || clearMail)
            {
                progress(10, "正在清理所选本机数据");
                data.CheckInstallLocation(dir);
                data.Clear(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
                    Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), clear, clearMail);
            }
            progress(65, "正在移除应用及快捷方式");
            File.Delete(Path.Combine(dir, App));
            Shortcut(dir, Environment.SpecialFolder.Programs, false);
            Shortcut(dir, Environment.SpecialFolder.DesktopDirectory, false);
            File.Delete(Path.Combine(dir, Uninstaller));
            Registry.CurrentUser.DeleteSubKey(Key, false);
            AegisData.RemoveEmpty(dir);
            progress(100, "卸载完成");
        }
    }
}
