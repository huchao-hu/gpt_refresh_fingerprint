using System;
using System.IO;
using System.Linq;
using System.Windows;
using System.Reflection;
using System.Windows.Media;
using System.Windows.Media.Imaging;

[assembly: AssemblyInformationalVersion("0.1.4")]

public static class InstallerChecks
{
    static void CheckPayloads(string root)
    {
        int last = -1;
        using (var output = new MemoryStream())
        {
            Deployment.Extract(Deployment.App, output, (percent, message) => {
                if (percent <= last || percent > 70) throw new Exception("Invalid extraction progress");
                last = percent;
            });
            if (last != 70 || !output.ToArray().SequenceEqual(File.ReadAllBytes(Path.Combine(root, "app.bin"))))
                throw new Exception("Application extraction failed");
        }
        using (var output = new MemoryStream())
        {
            Deployment.Extract(Deployment.Uninstaller, output, (percent, message) => {
                throw new Exception("Unexpected uninstaller progress");
            });
            if (!output.ToArray().SequenceEqual(File.ReadAllBytes(Path.Combine(root, "remove.bin"))))
                throw new Exception("Uninstaller extraction failed");
        }
        foreach (string name in new[] { "mismatch", "missing", "partial" })
        {
            try { Deployment.Extract(name, Stream.Null, null); throw new Exception("Accepted invalid resource: " + name); }
            catch (InvalidDataException) {}
        }
    }

    static void CheckLayout(Window window, int minHeight, int maxHeight, string filename)
    {
        var panel = (FrameworkElement)window.Content;
        panel.Measure(new Size(window.Width, 800));
        panel.Arrange(new Rect(0, 0, window.Width, panel.DesiredSize.Height));
        panel.UpdateLayout();
        if (panel.ActualHeight < minHeight || panel.ActualHeight > maxHeight) throw new Exception("Window layout: " + filename);
        string preview = Environment.GetEnvironmentVariable("AEGIS_TEST_PREVIEW");
        if (String.IsNullOrEmpty(preview)) return;
        var pixels = new RenderTargetBitmap((int)window.Width,(int)Math.Ceiling(panel.ActualHeight),96,96,PixelFormats.Pbgra32);
        pixels.Render(panel);
        var png = new PngBitmapEncoder();
        png.Frames.Add(BitmapFrame.Create(pixels));
        using (var file=File.Create(Path.Combine(preview,filename))) png.Save(file);
    }

    static void Reject(Action action, string message)
    {
        try { action(); }
        catch (IOException) { return; }
        throw new Exception(message);
    }

    static void Fixture(string root, string file, string value = "fixture")
    {
        string path = Path.Combine(root, file);
        Directory.CreateDirectory(Path.GetDirectoryName(path));
        File.WriteAllText(path, value);
    }

    static void CheckDataLocation(string root)
    {
        string app = Path.Combine(root, "com.goelia.gpt-refresh-fingerprint");
        string storage = Path.Combine(app, "storage");
        string location = Path.Combine(storage, "location.json");
        string backup = Path.Combine(storage, "location.prev.json");
        string access = Path.Combine(storage, "access.lock");
        string target = Path.Combine(root, "自选 位置", "AegisData");
        string marker = Path.Combine(target, ".aegis-data.json");
        string id = Guid.NewGuid().ToString("D");
        string initial = "{\"version\":1,\"id\":\"" + id + "\",\"mail\":true,\"profiles\":true}";
        Func<string,string> record = path => "{\"version\":1,\"active\":{\"id\":\"" + id +
            "\",\"root\":\"" + path.Replace("\\", "\\\\") + "\"},\"pending\":null,\"cleanup\":null}";
        string active = record(target);
        Action checkInstall = () => {
            using (var data = AegisData.Acquire(root, true)) data.CheckInstallLocation(Path.Combine(root, "Programs"));
        };
        Action erase = () => {
            using (var data = AegisData.Acquire(root)) data.Clear(root, root, true, true);
        };
        // 模拟安装、便携和只读窗口共用的锁，两种打开顺序均拒绝并发操作。
        using (File.Open(access, FileMode.OpenOrCreate, FileAccess.ReadWrite, FileShare.ReadWrite))
            Reject(erase, "Uninstall while a read-only instance is running");
        using (var data = AegisData.Acquire(root))
            Reject(() => File.Open(access, FileMode.Open, FileAccess.ReadWrite, FileShare.ReadWrite).Dispose(),
                "Shared reader during upgrade");

        Fixture(app, @"mail\mail.sqlite3");
        Fixture(root, @".codex\fingerprint_guard.log");
        Fixture(root, @"outside\mail\mail.sqlite3");
        Fixture(root, @"outside\.aegis-data.json", initial);
        File.WriteAllText(backup, active);
        Reject(erase, "Missing current record silently fell back to legacy");
        File.WriteAllText(location, "{\"version\":1,\"active\":null,\"pending\":null,\"cleanup\":null}");
        checkInstall();
        foreach (string invalid in new[] { "broken", active.Replace("\"version\":1", "\"version\":9"),
            active.Replace("\"pending\":null", "\"pending\":{\"id\":\"pending\"}") })
        {
            File.WriteAllText(location, invalid);
            Reject(checkInstall, "Update during migration or unreadable location");
            Reject(erase, "Uninstall during migration or unreadable location");
        }
        File.WriteAllText(location, active.Replace("\"cleanup\":null", "\"cleanup\":{\"old\":{}}"));
        checkInstall();
        Reject(erase, "Unfinished cleanup was erased");
        File.WriteAllText(location, active);
        checkInstall();
        using (var data = AegisData.Acquire(root))
        {
            data.Clear(root, root, false, false);
            Reject(() => data.CheckInstallLocation(Path.Combine(target, "program")), "Install inside storage");
            Reject(() => data.CheckInstallLocation(Path.GetDirectoryName(target)), "Install above storage");
        }
        if (Directory.Exists(target)) throw new Exception("Default uninstall created a missing data directory");
        Reject(erase, "Disconnected data volume");
        foreach (string invalid in new[] { @"relative\folder", Path.GetPathRoot(root),
            Path.Combine(root, @".codex\account_profiles\linked"), Path.Combine(root, "linked-storage"),
            Path.Combine(root, @"x\..\outside") })
        {
            File.WriteAllText(location, record(invalid));
            Reject(erase, "Unsafe storage root accepted: " + invalid);
        }
        File.WriteAllText(location, active);
        Fixture(target, @"mail\mail.sqlite3");
        Reject(erase, "Missing marker");
        File.WriteAllText(marker, initial.Replace(id, Guid.NewGuid().ToString("D")));
        Reject(erase, "Stale marker");
        File.WriteAllText(marker, initial);
        File.SetAttributes(marker, FileAttributes.ReadOnly);
        try { Reject(erase, "Read-only marker"); }
        finally { File.SetAttributes(marker, FileAttributes.Normal); }
        if (!File.Exists(Path.Combine(target, @"mail\mail.sqlite3"))) throw new Exception("Marker check came too late");

        string waiting = active.Replace("\"cleanup\":null", "\"cleanup\":null,\"legacy_cleanup\":true");
        File.WriteAllText(location, waiting);
        Fixture(target, @"settings\legacy-preferences.json");
        Fixture(target, @"settings\legacy-background.json");
        Fixture(app, @"EBWebView\prefs");
        checkInstall();
        Reject(erase, "Full cleanup while legacy settings are pending");
        using (var data = AegisData.Acquire(root))
        {
            Reject(() => data.Clear(root, root, true, false), "Legacy audit lost on settings cleanup");
            if (!File.Exists(Path.Combine(target, @"mail\mail.sqlite3"))) throw new Exception("Partial removal before refusal");
            data.Clear(root, root, false, true);
        }
        if (File.Exists(Path.Combine(target, @"mail\mail.sqlite3")) || !File.Exists(Path.Combine(app, @"EBWebView\prefs")) ||
            !File.Exists(Path.Combine(target, @"settings\legacy-preferences.json")) ||
            !File.Exists(Path.Combine(target, @"settings\legacy-background.json")) || File.ReadAllText(location) != waiting ||
            !File.ReadAllText(marker).Contains("\"mail\":false")) throw new Exception("Pending legacy cleanup scope");
        File.WriteAllText(location, active);

        string[] profiles = { @"profiles\account_profiles\a\profile_meta.json", @"profiles\account_profiles\a\web_Codex\cache",
            @"profiles\account_profiles\_retired\old\installation_id", @"profiles\account_profiles\_prev_x\installation_id",
            @"profiles\.active_fingerprint_account", @"profiles\.active_fingerprint_meta.json",
            @"logs\fingerprint_guard.log", @"logs\fingerprint_guard.log.old", @"settings\close-behavior.json",
            @"settings\preferences.json", @"settings\background.json", @"settings\legacy-background.json",
            @"settings\legacy-preferences.json", @"settings\images\My_image-3.webp" };
        string[] mail = { @"mail\mail.sqlite3", @"mail\mail.sqlite3-wal", @"mail\mail.sqlite3-shm",
            @"mail\mail.sqlite3-journal", @"mail\mail.before-v10-" + new string('a',64) + ".sqlite3",
            @"mail\mail.before-v11-" + new string('b',64) + ".sqlite3",
            @"mail\mail.before-v12-" + new string('c',64) + ".sqlite3" };
        string[] other = { "notes.txt", @"profiles\account_profiles\a\unknown", @"mail\mail.before-v10-user.sqlite3",
            @"mail\mail.before-v11-user.sqlite3", @"mail\mail.before-v12-user.sqlite3",
            @"mail\mail.before-v13-" + new string('a',64) + ".sqlite3",
            @"settings\images\holiday.png", @"settings\images\a.b.webp", @"settings\gpt-accounts.v1.json",
            @"settings\gpt-accounts.sqlite3", @"settings\gpt-accounts.sqlite3.initialized" };
        foreach (int mode in new[] { 0, 1, 2, 3 })
        {
            bool clear = (mode & 1) != 0, clearMail = (mode & 2) != 0;
            File.WriteAllText(marker, initial);
            foreach (string item in profiles.Concat(mail).Concat(other)) Fixture(target, item);
            using (var data = AegisData.Acquire(root)) data.Clear(root, root, clear, clearMail);
            foreach (string item in profiles.Concat(mail).Concat(other))
            {
                bool gone = profiles.Contains(item) ? clear : (mail.Contains(item) && clearMail);
                if (File.Exists(Path.Combine(target,item)) == gone) throw new Exception("Incorrect scope " + mode + ": " + item);
            }
            string flags = File.ReadAllText(marker);
            if (!flags.Contains(id) || !flags.Contains("\"mail\":" + (clearMail ? "false" : "true")) ||
                !flags.Contains("\"profiles\":" + (clear ? "false" : "true")) || File.ReadAllText(location) != active ||
                File.ReadAllText(backup) != active) throw new Exception("Lost data marker or locator");
        }
        // 迁移时没有的类别可在后续重新创建，清理范围由本次选择决定。
        Fixture(target, mail[0]);
        Fixture(target, profiles[0]);
        erase();
        if (File.Exists(Path.Combine(target, mail[0])) || File.Exists(Path.Combine(target, profiles[0])) ||
            !File.Exists(Path.Combine(root, @"outside\mail\mail.sqlite3")) ||
            !File.Exists(Path.Combine(app, @"mail\mail.sqlite3")) || !File.Exists(Path.Combine(root, @".codex\fingerprint_guard.log")))
            throw new Exception("Uninstall used an outdated data location or marker");
    }

    public static void Run(string root)
    {
        CheckPayloads(root);
        if (!Deployment.IsUpgrade("0.1.9", "0.1.10") || Deployment.IsUpgrade(null, "0.1.10")
            || Deployment.IsUpgrade("0.1.10", "0.1.10") || Deployment.IsUpgrade("0.1.10", "0.1.9"))
            throw new Exception("Unexpected upgrade notification");
        var updateArgs = new[] { "/P", "/UPDATE", "/R", "/ARGS", "--minimized", "--unknown" };
        if (!Wizard.IsUpdate(updateArgs) || !Wizard.IsUpdate(new[] { "/P", "/R", "/UPDATE", "/ARGS" })
            || Wizard.IsUpdate(new[] { "/P", "/ARGS", "/UPDATE" }) || Wizard.IsUpdate(new string[0]))
            throw new Exception("Unexpected updater mode");
        if (Wizard.RestartArguments(updateArgs) != "--minimized"
            || Wizard.RestartArguments(new[] { "/UPDATE", "/R", "/ARGS", "--unknown" }) != "")
            throw new Exception("Unexpected relaunch arguments");

        // 只构造窗口，不进入 Main，不替换真实文件或启动应用。
        var automatic = new Wizard(false, true);
        var progressWindow = (Window)typeof(Wizard).GetField("window", BindingFlags.Instance|BindingFlags.NonPublic).GetValue(automatic);
        foreach (string name in new[] { "Bar", "Artwork", "Product", "Info", "Removal", "Primary", "Custom", "Options" })
            if (((FrameworkElement)progressWindow.FindName(name)).Visibility != Visibility.Collapsed)
                throw new Exception("Interactive UI visible in update mode: " + name);
        foreach (string name in new[] { "UpdateHeader", "Progress" })
            if (((FrameworkElement)progressWindow.FindName(name)).Visibility != Visibility.Visible)
                throw new Exception("Missing update UI: " + name);
        typeof(Wizard).GetMethod("Progress", BindingFlags.Instance|BindingFlags.NonPublic)
            .Invoke(automatic, new object[] { 75, "正在替换旧版本" });
        CheckLayout(progressWindow, 100, 200, "update-installing.png");
        progressWindow.Close();

        foreach (bool removing in new[] {false,true})
        {
            var wizard = new Wizard(removing, false);
            var window = (Window)typeof(Wizard).GetField("window", BindingFlags.Instance|BindingFlags.NonPublic).GetValue(wizard);
            if (((System.Windows.Controls.CheckBox)window.FindName("Erase")).IsChecked != false ||
                ((System.Windows.Controls.CheckBox)window.FindName("EraseMail")).IsChecked != false)
                throw new Exception("Unexpected cleanup default");
            CheckLayout(window, 400, 650, removing ? "remove.png" : "setup.png");
            window.Close();
        }
        string[] keep = { @".codex\auth.json", @".codex\installation_id", @".codex\sessions\test",
            @".codex\account_profiles\a\unknown", @"outside\installation_id", @"outside\profile_meta.json",
            @".antigravity_cockpit\config.json", @"com.goelia.gpt-refresh-fingerprint\unknown",
            @"com.goelia.gpt-refresh-fingerprint\gpt-accounts.sqlite3",
            @"com.goelia.gpt-refresh-fingerprint\gpt-accounts.sqlite3.initialized" };
        string[] remove = { @".codex\account_profiles\a\profile_meta.json", @".codex\account_profiles\a\web_Codex\data",
            @".codex\account_profiles\_retired\old\installation_id", @".codex\fingerprint_guard.log",
            @"com.goelia.gpt-refresh-fingerprint\close-behavior.json", @"com.goelia.gpt-refresh-fingerprint\EBWebView\prefs" };
        foreach (var paths in new[] { keep, remove })
            foreach (var file in paths)
            {
                string path = Path.Combine(root, file);
                Directory.CreateDirectory(Path.GetDirectoryName(path));
                File.WriteAllText(path, "test");
            }
        foreach (var path in new[]{ root, Path.GetPathRoot(root), Path.Combine(root,@".codex\account_profiles\linked\app") })
        {
            try { Deployment.Location(path, null); throw new Exception("Unsafe path accepted"); }
            catch (IOException) {}
        }
        Deployment.Location(Path.Combine(root, "my apps", "Aegis"), null);
        string mail = Path.Combine(root, @"com.goelia.gpt-refresh-fingerprint\mail");
        Directory.CreateDirectory(mail);
        string db = Path.Combine(mail, "mail.sqlite3");
        string other = Path.Combine(mail, "keep");
        File.WriteAllText(db, "test");
        File.WriteAllText(db + "-wal", "test");
        File.WriteAllText(other, "test");
        using (var data = AegisData.Acquire(root)) data.Clear(root, root, true, false);
        if (!File.Exists(db)) throw new Exception("Mail must survive normal cleanup");
        using (File.Open(Path.Combine(mail,"writer.lock"),FileMode.Create,FileAccess.ReadWrite,FileShare.None))
        {
            using (var data = AegisData.Acquire(root))
                Reject(() => data.Clear(root, root, false, true), "Mail cleanup while active");
        }
        if (!File.Exists(db)) throw new Exception("Mail in use");
        using (var data = AegisData.Acquire(root)) data.Clear(root, root, false, true);
        if (File.Exists(db) || File.Exists(db+"-wal") || !File.Exists(other)) throw new Exception("Mailbox cleanup scope");
        foreach (var file in keep) if (!File.Exists(Path.Combine(root,file))) throw new Exception(file);
        foreach (var file in remove) if (File.Exists(Path.Combine(root,file))) throw new Exception(file);
        CheckDataLocation(root);
    }
}
