using System;
using System.IO;
using System.Windows;
using System.Reflection;
using System.Windows.Media;
using System.Windows.Media.Imaging;

[assembly: AssemblyInformationalVersion("0.1.4")]

public static class InstallerChecks
{
    public static void Run(string root)
    {
        foreach (bool removing in new[] {false,true})
        {
            var wizard = new Wizard(removing, false);
            var window = (Window)typeof(Wizard).GetField("window", BindingFlags.Instance|BindingFlags.NonPublic).GetValue(wizard);
            if (((System.Windows.Controls.CheckBox)window.FindName("Erase")).IsChecked != false)
                throw new Exception("Unexpected cleanup default");
            var panel = (FrameworkElement)window.Content;
            panel.Measure(new Size(568, 800));
            panel.Arrange(new Rect(0, 0, 568, panel.DesiredSize.Height));
            panel.UpdateLayout();
            if (panel.ActualHeight < 400 || panel.ActualHeight > 650) throw new Exception("Window layout");
            string preview = Environment.GetEnvironmentVariable("AEGIS_TEST_PREVIEW");
            if (!String.IsNullOrEmpty(preview))
            {
                var pixels = new RenderTargetBitmap(568,(int)Math.Ceiling(panel.ActualHeight),96,96,PixelFormats.Pbgra32);
                pixels.Render(panel);
                var png = new PngBitmapEncoder();
                png.Frames.Add(BitmapFrame.Create(pixels));
                using (var file=File.Create(Path.Combine(preview,removing ? "remove.png" : "setup.png"))) png.Save(file);
            }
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
        AegisData.Clear(root,root,root);
        foreach (var file in keep) if (!File.Exists(Path.Combine(root,file))) throw new Exception(file);
        foreach (var file in remove) if (File.Exists(Path.Combine(root,file))) throw new Exception(file);
    }
}
