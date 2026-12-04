using System;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Text;
using System.Windows.Forms;

namespace NBTExplorer.Windows
{
    // Outside Windows, uses the desktop's own file chooser through zenity; the WinForms dialog is the fallback.
    internal static class SystemFileDialog
    {
        // Returns the chosen paths, or null if the user cancelled.
        public static string[] Show (FileDialog dialog)
        {
            OpenFileDialog open = dialog as OpenFileDialog;

            StringBuilder args = new StringBuilder("--file-selection");
            if (open == null)
                args.Append(" --save");
            else if (open.Multiselect)
                args.Append(" --multiple --separator=\"\n\"");

            AddOption(args, "title", dialog.Title);
            AddDirectory(args, dialog.InitialDirectory);

            string[] filter = (dialog.Filter ?? "").Split('|');
            for (int i = 0; i + 1 < filter.Length; i += 2)
                AddOption(args, "file-filter", filter[i] + " | " + filter[i + 1].Replace(';', ' '));

            string[] paths;
            if (TryZenity(args.ToString(), out paths))
                return paths;

            return dialog.ShowDialog() == DialogResult.OK ? dialog.FileNames : null;
        }

        // Returns the chosen directory, or null if the user cancelled.
        public static string Show (FolderBrowserDialog dialog)
        {
            StringBuilder args = new StringBuilder("--file-selection --directory");
            AddDirectory(args, dialog.SelectedPath);

            string[] paths;
            if (TryZenity(args.ToString(), out paths))
                return paths == null ? null : paths[0];

            return dialog.ShowDialog() == DialogResult.OK ? dialog.SelectedPath : null;
        }

        private static void AddDirectory (StringBuilder args, string path)
        {
            if (!string.IsNullOrEmpty(path))
                AddOption(args, "filename", path.TrimEnd(Path.DirectorySeparatorChar) + Path.DirectorySeparatorChar);
        }

        private static void AddOption (StringBuilder args, string name, string value)
        {
            if (!string.IsNullOrEmpty(value))
                args.Append(" --" + name + "=\"" + value.Replace("\\", "\\\\").Replace("\"", "\\\"") + "\"");
        }

        // False means zenity could not show a dialog.
        // shortcut: the window does not repaint while the dialog is open; wait asynchronously if that becomes a problem.
        private static bool TryZenity (string args, out string[] paths)
        {
            paths = null;
            if (Interop.IsWindows)
                return false;

            ProcessStartInfo info = new ProcessStartInfo("zenity", args);
            info.UseShellExecute = false;
            info.RedirectStandardOutput = true;
            info.StandardOutputEncoding = Encoding.UTF8;

            try {
                using (Process process = Process.Start(info)) {
                    string output = process.StandardOutput.ReadToEnd();
                    process.WaitForExit();

                    if (process.ExitCode == 0)
                        paths = output.Split(new char[] { '\n' }, StringSplitOptions.RemoveEmptyEntries);

                    // 1 is "cancelled"; anything else is a failure.
                    return process.ExitCode == 1 || (paths != null && paths.Length > 0);
                }
            }
            catch (Win32Exception) {
                return false;
            }
        }
    }
}
