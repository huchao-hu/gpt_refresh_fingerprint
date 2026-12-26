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
            @".antigravity_cockpit\config.json", @"com.goelia.gpt-refresh-fingerprint\unknown" };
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
        AegisData.Clear(root,root,root);
        if (!File.Exists(db)) throw new Exception("Mail must survive normal cleanup");
        using (File.Open(Path.Combine(mail,"writer.lock"),FileMode.Create,FileAccess.ReadWrite,FileShare.None))
        {
            try { AegisData.ClearMail(root); throw new Exception("Mail cleanup while active"); }
            catch (IOException) {}
        }
        if (!File.Exists(db)) throw new Exception("Mail in use");
        AegisData.ClearMail(root);
        if (File.Exists(db) || File.Exists(db+"-wal") || !File.Exists(other)) throw new Exception("Mailbox cleanup scope");
        foreach (var file in keep) if (!File.Exists(Path.Combine(root,file))) throw new Exception(file);
        foreach (var file in remove) if (File.Exists(Path.Combine(root,file))) throw new Exception(file);
    }
}
