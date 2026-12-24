using System;
using System.IO;
using System.Linq;

// Only remove Aegis-owned files. Never traverse a junction, even inside an archive.
internal static class AegisData
{
    const string AppId = "com.goelia.gpt-refresh-fingerprint";

    internal static bool Linked(string path)
    {
        return (File.GetAttributes(path) & FileAttributes.ReparsePoint) != 0;
    }

    static bool Folder(string path) { return Directory.Exists(path) && !Linked(path); }

    static void RemoveFile(string dir, string name)
    {
        string file = Path.Combine(dir, name);
        if (File.Exists(file) && !Linked(file)) File.Delete(file);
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
            if (!File.Exists(Path.Combine(profile, "profile_meta.json")) &&
                !File.Exists(Path.Combine(profile, "installation_id"))) continue;
            RemoveCache(Path.Combine(profile, "web_Codex"));
            RemoveFile(profile, "models_cache.json");
            RemoveFile(profile, "installation_id");
            RemoveFile(profile, "profile_meta.json");
            RemoveEmpty(profile);
        }
        RemoveEmpty(dir);
    }

    internal static void ClearMail(string local)
    {
        string parent = Path.Combine(local, AppId);
        string dir = Path.Combine(parent, "mail");
        if (!Folder(parent) || !Folder(dir)) return;
        string guard = Path.Combine(dir, "writer.lock");
        if (File.Exists(guard) && Linked(guard)) throw new IOException("邮箱锁文件异常，已停止清理。");
        // 与便携版共用，持有独占句柄后才允许移除。未知文件和链接始终保留。
        using (File.Open(guard, FileMode.OpenOrCreate, FileAccess.ReadWrite, FileShare.None))
        {
            foreach (string suffix in new[] { "", "-journal", "-wal", "-shm" })
                RemoveFile(dir, "mail.sqlite3" + suffix);
        }
        RemoveFile(dir, "writer.lock");
        RemoveEmpty(dir);
        RemoveEmpty(parent);
    }

    internal static void Clear(string home, string local, string roaming)
    {
        string codex = Path.Combine(home, ".codex");
        if (Folder(codex))
        {
            Archives(Path.Combine(codex, "account_profiles"), false);
            foreach (string file in new[] { ".active_fingerprint_account", ".active_fingerprint_meta.json",
                                           "fingerprint_guard.log", ".fingerprint_guard.pid" })
                RemoveFile(codex, file);
        }
        string config = Path.Combine(roaming, AppId);
        if (Folder(config)) RemoveFile(config, "close-behavior.json");
        RemoveEmpty(config);
        string browser = Path.Combine(local, AppId);
        if (Folder(browser)) RemoveCache(Path.Combine(browser, "EBWebView"));
        RemoveEmpty(browser);
    }
}
