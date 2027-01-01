using System;
using System.IO;
using System.Linq;
using System.Runtime.Serialization;
using System.Runtime.Serialization.Json;
using System.Text.RegularExpressions;
using System.Threading;

// Only remove Aegis-owned files. Never traverse a junction, even inside an archive.
internal sealed class AegisData : IDisposable
{
    const string AppId = "com.goelia.gpt-refresh-fingerprint";
    const string InvalidLocation = "无法验证数据位置，请先打开 Codex Aegis 恢复数据位置后重试。";
    readonly FileStream access;
    readonly string appDir;
    readonly Location location;

    [DataContract]
    sealed class Location
    {
        [DataMember(IsRequired = true)] public int version;
        [DataMember(IsRequired = true)] public Target active;
        [DataMember(IsRequired = true)] public object pending;
        [DataMember(IsRequired = true)] public object cleanup;
        [DataMember] public bool legacy_cleanup;
    }

    [DataContract]
    sealed class Target
    {
        [DataMember(IsRequired = true)] public string root;
        [DataMember(IsRequired = true)] public string id;
    }

    [DataContract]
    sealed class Marker
    {
        [DataMember(IsRequired = true)] public int version;
        [DataMember(IsRequired = true)] public string id;
        [DataMember(IsRequired = true)] public bool mail;
        [DataMember(IsRequired = true)] public bool profiles;
    }

    AegisData(FileStream handle, string appDir, Location location)
    {
        access = handle;
        this.appDir = appDir;
        this.location = location;
    }

    public void Dispose() { access.Dispose(); }

    // 区分不存在与无法访问，定位记录损坏、权限错误或遇到链接时均不能降级清理默认目录。
    static bool Plain(string path, bool directory)
    {
        FileAttributes attributes;
        try { attributes = File.GetAttributes(path); }
        catch (FileNotFoundException) { return false; }
        catch (DirectoryNotFoundException) { return false; }
        if ((attributes & FileAttributes.ReparsePoint) != 0 ||
            ((attributes & FileAttributes.Directory) != 0) != directory)
            throw new IOException(InvalidLocation);
        return true;
    }

    static bool PlainDirectory(string path)
    {
        string parent = Path.GetDirectoryName(path);
        return (parent == null || PlainDirectory(parent)) && Plain(path, true);
    }

    static T Read<T>(string path) where T : class
    {
        using (var stream = File.OpenRead(path))
        {
            if (stream.Length == 0 || stream.Length > 1024 * 1024) throw new IOException(InvalidLocation);
            try
            {
                var value = (T)new DataContractJsonSerializer(typeof(T)).ReadObject(stream);
                if (value == null) throw new IOException(InvalidLocation);
                return value;
            }
            catch (SerializationException e) { throw new IOException(InvalidLocation, e); }
        }
    }

    static FileStream Lock(string path, bool updating)
    {
        Plain(path, false);
        for (int i = 0; ; i++)
        {
            try { return File.Open(path, FileMode.OpenOrCreate, FileAccess.ReadWrite, FileShare.None); }
            catch (IOException e)
            {
                if ((e.HResult & 0xffff) != 32) throw;
                if (!updating || i >= 19)
                    throw new IOException("数据目录仍在使用，请退出所有窗口（含便携版和只读窗口）后重试。", e);
                Thread.Sleep(250);
            }
        }
    }

    // 与两种版本及只读窗口互斥。安装、卸载和清理期间始终保留同一个独占句柄。
    internal static AegisData Acquire(string local, bool updating = false)
    {
        string app = Path.Combine(local, AppId);
        string storage = Path.Combine(app, "storage");
        if (!PlainDirectory(storage)) Directory.CreateDirectory(storage);
        var handle = Lock(Path.Combine(storage, "access.lock"), updating);
        try
        {
            string path = Path.Combine(storage, "location.json");
            Location state;
            if (Plain(path, false))
            {
                state = Read<Location>(path);
                if (state.version != 1) throw new IOException(InvalidLocation);
                if (state.pending != null)
                    throw new IOException("数据迁移尚未完成，请先启动 Codex Aegis 完成迁移或恢复后重试。");
                if (state.active != null) CheckTarget(state.active);
            }
            else
            {
                if (Plain(Path.Combine(storage, "location.prev.json"), false)) throw new IOException(InvalidLocation);
                state = new Location();
            }
            return new AegisData(handle, app, state);
        }
        catch { handle.Dispose(); throw; }
    }

    static bool Overlap(string a, string b)
    {
        a = a.TrimEnd('\\') + "\\";
        b = b.TrimEnd('\\') + "\\";
        return a.StartsWith(b, StringComparison.OrdinalIgnoreCase) || b.StartsWith(a, StringComparison.OrdinalIgnoreCase);
    }

    internal void CheckInstallLocation(string dir)
    {
        if (Overlap(dir, appDir) || (location.active != null && Overlap(dir, location.active.root)))
            throw new IOException("安装目录与数据目录不能相同或互相包含。");
    }

    static void CheckTarget(Target target)
    {
        string root = target.root;
        Guid id;
        if (String.IsNullOrEmpty(root) || !Regex.IsMatch(root, @"\A[A-Za-z]:[\\/]") ||
            !(Guid.TryParseExact(target.id, "D", out id) || Guid.TryParseExact(target.id, "N", out id)) ||
            id == Guid.Empty) throw new IOException(InvalidLocation);
        root = root.Replace('/', '\\').TrimEnd('\\');
        if (root.Length <= 3 || root.IndexOf(':', 2) >= 0 || root.IndexOfAny(Path.GetInvalidPathChars()) >= 0 ||
            root.Split('\\').Any(s => s.EndsWith(".") || s.EndsWith(" ")) ||
            !String.Equals(Path.GetFullPath(root), root, StringComparison.OrdinalIgnoreCase))
            throw new IOException(InvalidLocation);
        target.root = root;
    }

    string VerifyMarker(string home, string roaming, out Marker marker)
    {
        var target = location.active;
        string root = target.root;
        if (Overlap(root, appDir) || Overlap(root, Path.Combine(home, ".codex")) ||
            Overlap(root, Path.Combine(home, ".antigravity_cockpit")) ||
            Overlap(root, Path.Combine(roaming, AppId)) || Overlap(root, Path.Combine(roaming, "Codex")))
            throw new IOException(InvalidLocation);
        var drive = new DriveInfo(Path.GetPathRoot(root)).DriveType;
        if ((drive != DriveType.Fixed && drive != DriveType.Removable && drive != DriveType.Ram) || !PlainDirectory(root))
            throw new IOException("数据目录不可用，未清理所选数据。请连接原磁盘后重试，或取消清理并保留数据。");
        string path = Path.Combine(root, ".aegis-data.json");
        if (!Plain(path, false) || (File.GetAttributes(path) & FileAttributes.ReadOnly) != 0)
            throw new IOException(InvalidLocation);
        marker = Read<Marker>(path);
        if (marker.version != 1 || marker.id != target.id) throw new IOException(InvalidLocation);
        return path;
    }

    static void SaveMarker(string path, Marker marker)
    {
        string temp = path + "." + Guid.NewGuid().ToString("N") + ".tmp";
        try
        {
            using (var output = File.Open(temp, FileMode.CreateNew, FileAccess.Write, FileShare.None))
            {
                new DataContractJsonSerializer(typeof(Marker)).WriteObject(output, marker);
                output.Flush(true);
            }
            File.Replace(temp, path, null);
        }
        finally { File.Delete(temp); }
    }

    internal static bool Linked(string path)
    {
        return (File.GetAttributes(path) & FileAttributes.ReparsePoint) != 0;
    }

    static bool Folder(string path) { return Directory.Exists(path) && !Linked(path); }

    static void RemoveFile(string dir, string name)
    {
        string file = Path.Combine(dir, name);
        if (Plain(file, false)) File.Delete(file);
    }

    internal static void RemoveEmpty(string dir)
    {
        if (Folder(dir) && !Directory.EnumerateFileSystemEntries(dir).Any()) Directory.Delete(dir);
    }

    static void RemoveCache(string dir)
    {
        if (!Folder(dir)) return;
        foreach (string file in Directory.GetFiles(dir)) RemoveFile(dir, Path.GetFileName(file));
        foreach (string child in Directory.GetDirectories(dir)) RemoveCache(child);
        RemoveEmpty(dir);
    }

    static void Archives(string dir, bool retired)
    {
        if (!Folder(dir)) return;
        foreach (string profile in Directory.GetDirectories(dir))
        {
            if (!Folder(profile)) continue;
            if (!retired && Path.GetFileName(profile).Equals("_retired", StringComparison.OrdinalIgnoreCase))
            {
                Archives(profile, true);
                continue;
            }
            if (!Plain(Path.Combine(profile, "profile_meta.json"), false) &&
                !Plain(Path.Combine(profile, "installation_id"), false)) continue;
            RemoveCache(Path.Combine(profile, "web_Codex"));
            RemoveFile(profile, "models_cache.json");
            RemoveFile(profile, "installation_id");
            RemoveFile(profile, "profile_meta.json");
            RemoveEmpty(profile);
        }
        RemoveEmpty(dir);
    }

    static void RemoveMatching(string dir, string pattern)
    {
        var allowed = new Regex(pattern, RegexOptions.CultureInvariant);
        foreach (string path in Directory.GetFiles(dir))
        {
            string name = Path.GetFileName(path);
            if (allowed.IsMatch(name)) RemoveFile(dir, name);
        }
    }

    static void ClearMail(string dir)
    {
        if (!PlainDirectory(dir)) return;
        string guard = Path.Combine(dir, "writer.lock");
        Plain(guard, false);
        // 与便携版共用，持有独占句柄后才允许移除。未知文件和链接始终保留。
        using (File.Open(guard, FileMode.OpenOrCreate, FileAccess.ReadWrite, FileShare.None))
        {
            RemoveMatching(dir, @"\Amail\.before-v(?:10|11|12)-[a-f0-9]{64}\.sqlite3\z");
            foreach (string suffix in new[] { "", "-journal", "-wal", "-shm" })
                RemoveFile(dir, "mail.sqlite3" + suffix);
        }
        RemoveFile(dir, "writer.lock");
        RemoveEmpty(dir);
    }

    static void ClearProfiles(string dir, string logs, string settings, bool custom)
    {
        if (PlainDirectory(dir))
        {
            Archives(Path.Combine(dir, "account_profiles"), false);
            RemoveFile(dir, ".active_fingerprint_account");
            RemoveFile(dir, ".active_fingerprint_meta.json");
            if (custom) RemoveEmpty(dir);
            else RemoveFile(dir, ".fingerprint_guard.pid");
        }
        if (PlainDirectory(logs))
        {
            RemoveFile(logs, "fingerprint_guard.log");
            RemoveFile(logs, "fingerprint_guard.log.old");
            if (custom) RemoveEmpty(logs);
        }
        if (PlainDirectory(settings))
        {
            RemoveFile(settings, "close-behavior.json");
            if (custom)
            {
                foreach (string name in new[] { "preferences.json", "background.json",
                                                "legacy-preferences.json", "legacy-background.json" })
                    RemoveFile(settings, name);
                string images = Path.Combine(settings, "images");
                if (Plain(images, true))
                {
                    RemoveMatching(images, @"\A[a-zA-Z0-9_-]{1,100}\.webp\z");
                    RemoveEmpty(images);
                }
            }
            RemoveEmpty(settings);
        }
    }

    // 保留定位记录和根标记。各项独立提交，避免卸载后重装时将主动清理误判为丢库。
    internal void Clear(string home, string roaming, bool profiles, bool mail)
    {
        if (!profiles && !mail) return;
        // 首次迁移后 WebView 的旧偏好核对还需要 settings 中的清单，不影响单独清除邮箱。
        if (location.cleanup != null || (profiles && location.legacy_cleanup))
            throw new IOException("旧数据尚未清理完毕，请先在设置中完成清理，或取消勾选并保留数据。");
        bool custom = location.active != null;
        Marker marker = null;
        string path = custom ? VerifyMarker(home, roaming, out marker) : null;
        string root = custom ? location.active.root : appDir;
        if (mail)
        {
            ClearMail(Path.Combine(root, "mail"));
            if (custom && marker.mail)
            {
                marker.mail = false;
                SaveMarker(path, marker);
            }
        }
        if (profiles)
        {
            string dir = custom ? Path.Combine(root, "profiles") : Path.Combine(home, ".codex");
            ClearProfiles(dir, custom ? Path.Combine(root, "logs") : dir,
                custom ? Path.Combine(root, "settings") : Path.Combine(roaming, AppId), custom);
            RemoveCache(Path.Combine(appDir, "EBWebView"));
            if (custom && marker.profiles)
            {
                marker.profiles = false;
                SaveMarker(path, marker);
            }
        }
    }
}
