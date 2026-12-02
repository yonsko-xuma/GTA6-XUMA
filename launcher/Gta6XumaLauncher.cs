using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Management;
using System.Net;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Media.Effects;
using System.Windows.Media.Imaging;
using System.Windows.Shapes;
using System.Windows.Threading;
using Microsoft.Win32;

namespace Gta6XumaLauncher
{
    public static class AppMeta
    {
        public const string Version = "2.14.0";
        // Preencha com "seu-usuario/seu-repositorio" para conectar todos os usuarios automaticamente.
        // Tambem pode ser configurado em CONFIG -> Repositorio GitHub (salvo em gta6-xuma-launcher.ini).
        public const string DefaultUpdateRepo = "yonsko-xuma/GTA6-XUMA";
        public const double WarmupQuickRequiredGb = 2.0;
        public const double WarmupFullRequiredGb = 10.0;
    }

    public static class LocaleHelper
    {
        public struct LocaleChoice
        {
            public string Value;
            public string Label;
            public string ShortLabel;
            public LocaleChoice(string value, string label, string shortLabel)
            {
                Value = value;
                Label = label;
                ShortLabel = shortLabel;
            }
        }

        public static string ActiveUiLang = DetectSystemUiLang();

        public static string SystemLocaleTag()
        {
            try
            {
                string name = CultureInfo.CurrentUICulture.Name;
                if (!string.IsNullOrWhiteSpace(name)) return name;
            }
            catch { }
            return "en-US";
        }

        public static string DetectSystemUiLang()
        {
            try
            {
                string iso = CultureInfo.CurrentUICulture.TwoLetterISOLanguageName.ToLowerInvariant();
                if (iso == "pt") return "pt";
                if (iso == "es") return "es";
            }
            catch { }
            return "en";
        }

        public static void ApplyUiLang(string configured)
        {
            string c = (configured ?? "").Trim().ToLowerInvariant();
            if (c.StartsWith("pt")) ActiveUiLang = "pt";
            else if (c.StartsWith("es")) ActiveUiLang = "es";
            else if (c.StartsWith("en")) ActiveUiLang = "en";
            else ActiveUiLang = DetectSystemUiLang();
        }

        public static string T(string pt, string en, string es)
        {
            if (ActiveUiLang == "en") return en;
            if (ActiveUiLang == "es") return es;
            return pt;
        }

        public static LocaleChoice[] UiLangChoices()
        {
            string sys = DetectSystemUiLang().ToUpperInvariant();
            return new[]
            {
                new LocaleChoice("", T("Automático (Sistema: " + sys + ")", "Auto (System: " + sys + ")", "Automático (Sistema: " + sys + ")"), "Auto (" + sys + ")"),
                new LocaleChoice("pt-BR", "Português (Brasil)", "PT-BR"),
                new LocaleChoice("en-US", "English (US)", "EN-US"),
                new LocaleChoice("es-ES", "Español", "ES")
            };
        }

        public static LocaleChoice[] GameLocaleChoices()
        {
            string sysTag = SystemLocaleTag();
            return new[]
            {
                new LocaleChoice("", T("Automático (Sistema: " + sysTag + ")", "Auto (System: " + sysTag + ")", "Automático (Sistema: " + sysTag + ")"), "Auto (" + sysTag + ")"),
                new LocaleChoice("pt-BR", "Português (Brasil) [pt-BR]", "PT-BR"),
                new LocaleChoice("en-US", "English (US) [en-US]", "EN-US"),
                new LocaleChoice("es-ES", "Español (España) [es-ES]", "ES-ES"),
                new LocaleChoice("es-MX", "Español (México) [es-MX]", "ES-MX"),
                new LocaleChoice("fr-FR", "Français [fr-FR]", "FR-FR"),
                new LocaleChoice("de-DE", "Deutsch [de-DE]", "DE-DE"),
                new LocaleChoice("it-IT", "Italiano [it-IT]", "IT-IT"),
                new LocaleChoice("pl-PL", "Polski [pl-PL]", "PL-PL"),
                new LocaleChoice("ru-RU", "Русский [ru-RU]", "RU-RU"),
                new LocaleChoice("ja-JP", "日本語 [ja-JP]", "JA-JP"),
                new LocaleChoice("ko-KR", "한국어 [ko-KR]", "KO-KR"),
                new LocaleChoice("zh-CN", "简体中文 [zh-CN]", "ZH-CN"),
                new LocaleChoice("zh-TW", "繁體中文 [zh-TW]", "ZH-TW")
            };
        }

        public static int IndexOf(LocaleChoice[] list, string val)
        {
            string norm = NormalizeLocale(val);
            for (int i = 0; i < list.Length; i++)
            {
                if (string.Equals(list[i].Value, norm, StringComparison.OrdinalIgnoreCase))
                    return i;
            }
            return 0;
        }

        public static string ShortLabelOf(LocaleChoice[] list, string val)
        {
            int idx = IndexOf(list, val);
            return list[idx].ShortLabel;
        }

        public static string NormalizeLocale(string raw)
        {
            string s = (raw ?? "").Trim().Replace('_', '-');
            if (s.Length == 0 || s.Equals("auto", StringComparison.OrdinalIgnoreCase) || s.Equals("system", StringComparison.OrdinalIgnoreCase))
                return "";
            return s;
        }
    }

    public class HardwareReport
    {
        public string GpuName = "GPU Direct3D 12";
        public double VramGb = 8.0;
        public string CpuName = "";
        public int Threads = Environment.ProcessorCount;
        public double RamGb = 16.0;
        public double PagefileGb = 16.0;
        public double CommitLimitGb = 32.0;
        public string TierLabel = "8 GB VRAM / 32 GB RAM";
        public string RecommendedPresetId = "series-s-720-quality";
        public string RecommendedTitle = "8GB/32GB · Series S 720p Quality + FG 2X";
        public string Reason = "Equilíbrio ideal entre nitidez, VRAM e FPS.";
        public string FgAdvice = "DLSS FG 2X / FSR 3 Auto";
        public bool LowRamWarning = false;
        public bool LowPagefileWarning = false;
        public bool NeedsFsr3 = false;
    }

    public static class HardwareAnalyzer
    {
        private static double DetectDedicatedVramGb(string gpuName)
        {
            double bestBytes = 0;
            try
            {
                const string cls = @"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
                using (var root = Registry.LocalMachine.OpenSubKey(cls))
                {
                    if (root != null)
                    {
                        foreach (var subName in root.GetSubKeyNames())
                        {
                            if (!Regex.IsMatch(subName, @"^\d{4}$")) continue;
                            try
                            {
                                using (var sub = root.OpenSubKey(subName))
                                {
                                    if (sub == null) continue;
                                    string desc = (sub.GetValue("DriverDesc") ?? "").ToString();
                                    object qw = sub.GetValue("HardwareInformation.qwMemorySize");
                                    double bytes = 0;
                                    if (qw is long) bytes = (long)qw;
                                    else if (qw is ulong) bytes = (ulong)qw;
                                    else if (qw is int) bytes = (uint)(int)qw;
                                    else if (qw is byte[] && ((byte[])qw).Length >= 8) bytes = BitConverter.ToUInt64((byte[])qw, 0);

                                    if (bytes <= 0)
                                    {
                                        object mem = sub.GetValue("HardwareInformation.MemorySize");
                                        if (mem is int) bytes = (uint)(int)mem;
                                        else if (mem is byte[] && ((byte[])mem).Length >= 4) bytes = BitConverter.ToUInt32((byte[])mem, 0);
                                    }

                                    if (bytes > 0)
                                    {
                                        if (!string.IsNullOrEmpty(gpuName) &&
                                            desc.IndexOf(gpuName, StringComparison.OrdinalIgnoreCase) >= 0)
                                        {
                                            return Math.Round(bytes / (1024.0 * 1024.0 * 1024.0), 1);
                                        }
                                        if (bytes > bestBytes) bestBytes = bytes;
                                    }
                                }
                            }
                            catch { }
                        }
                    }
                }
            }
            catch { }

            if (bestBytes > 0) return Math.Round(bestBytes / (1024.0 * 1024.0 * 1024.0), 1);

            // Fallback via WMI AdapterRAM (limited to 4GB on 32-bit uint)
            try
            {
                using (var searcher = new ManagementObjectSearcher("SELECT Name, AdapterRAM FROM Win32_VideoController"))
                {
                    foreach (ManagementObject obj in searcher.Get())
                    {
                        if (obj["AdapterRAM"] == null) continue;
                        double bytes = Convert.ToDouble(obj["AdapterRAM"]);
                        if (bytes > bestBytes) bestBytes = bytes;
                    }
                }
            }
            catch { }
            return bestBytes > 0 ? Math.Round(bestBytes / (1024.0 * 1024.0 * 1024.0), 1) : 8.0;
        }

        public static HardwareReport Analyze()
        {
            var r = new HardwareReport();
            try
            {
                using (var searcher = new ManagementObjectSearcher("SELECT Name FROM Win32_VideoController"))
                {
                    foreach (ManagementObject obj in searcher.Get())
                    {
                        string name = (obj["Name"] ?? "").ToString().Trim();
                        if (string.IsNullOrEmpty(name)) continue;
                        if (name.IndexOf("NVIDIA", StringComparison.OrdinalIgnoreCase) >= 0 ||
                            name.IndexOf("AMD", StringComparison.OrdinalIgnoreCase) >= 0 ||
                            name.IndexOf("Radeon", StringComparison.OrdinalIgnoreCase) >= 0 ||
                            name.IndexOf("RTX", StringComparison.OrdinalIgnoreCase) >= 0 ||
                            name.IndexOf("Arc", StringComparison.OrdinalIgnoreCase) >= 0)
                        {
                            r.GpuName = name;
                            break;
                        }
                        r.GpuName = name;
                    }
                }
            }
            catch { }

            r.VramGb = DetectDedicatedVramGb(r.GpuName);

            try
            {
                using (var searcher = new ManagementObjectSearcher("SELECT Name FROM Win32_Processor"))
                {
                    foreach (ManagementObject obj in searcher.Get())
                    {
                        r.CpuName = (obj["Name"] ?? "").ToString().Trim();
                        break;
                    }
                }
                using (var searcher = new ManagementObjectSearcher("SELECT TotalPhysicalMemory FROM Win32_ComputerSystem"))
                {
                    foreach (ManagementObject obj in searcher.Get())
                    {
                        r.RamGb = Math.Round(Convert.ToDouble(obj["TotalPhysicalMemory"]) / (1024.0 * 1024.0 * 1024.0));
                        break;
                    }
                }
                using (var searcher = new ManagementObjectSearcher("SELECT TotalVirtualMemorySize, TotalVisibleMemorySize FROM Win32_OperatingSystem"))
                {
                    foreach (ManagementObject obj in searcher.Get())
                    {
                        double totalVirtKb = Convert.ToDouble(obj["TotalVirtualMemorySize"]);
                        double totalPhysKb = Convert.ToDouble(obj["TotalVisibleMemorySize"]);
                        r.CommitLimitGb = Math.Max(0.0, totalVirtKb / (1024.0 * 1024.0));
                        r.PagefileGb = Math.Max(0.0, (totalVirtKb - totalPhysKb) / (1024.0 * 1024.0));
                        break;
                    }
                }
            }
            catch { }

            if (!string.IsNullOrEmpty(r.CpuName))
            {
                r.CpuName = Regex.Replace(r.CpuName, @"\s+", " ")
                    .Replace("13th Gen Intel(R) Core(TM) ", "Intel ")
                    .Replace("14th Gen Intel(R) Core(TM) ", "Intel ")
                    .Replace("12th Gen Intel(R) Core(TM) ", "Intel ")
                    .Replace("Intel(R) Core(TM) ", "Intel ");
            }
            else
            {
                r.CpuName = r.Threads + " Threads";
            }

            string upperGpu = r.GpuName.ToUpperInvariant();
            bool isRtx50 = upperGpu.IndexOf("RTX 50", StringComparison.Ordinal) >= 0;
            bool isRtx40 = upperGpu.IndexOf("RTX 40", StringComparison.Ordinal) >= 0;
            bool isRtx = upperGpu.IndexOf("RTX", StringComparison.Ordinal) >= 0;

            if (isRtx50) { r.FgAdvice = "DLSS FG 2X–4X nativo"; r.NeedsFsr3 = false; }
            else if (isRtx40) { r.FgAdvice = "DLSS FG 2X nativo"; r.NeedsFsr3 = false; }
            else if (isRtx) { r.FgAdvice = "DLSS + AMD FSR 3 FG 2X"; r.NeedsFsr3 = true; }
            else { r.FgAdvice = "Sem DLSS (upscaler nativo)"; r.NeedsFsr3 = false; }

            int vramRounded = (int)Math.Round(r.VramGb);
            int ramRounded = (int)Math.Round(r.RamGb);
            r.LowRamWarning = ramRounded <= 20;
            // GTA VI + D3D12 + NVIDIA DXC/PTX shader compiles peak at 32-44 GB total system commit.
            // Flag low pagefile whenever < 16 GB or total commit limit < 48 GB (even on 32 GB RAM PCs).
            r.LowPagefileWarning = r.PagefileGb < 16.0 || r.CommitLimitGb < 48.0;

            if (vramRounded <= 8 && ramRounded <= 20)
            {
                r.TierLabel = string.Format("{0} GB VRAM · {1} GB RAM (Leve 720p)", vramRounded, ramRounded);
                r.RecommendedPresetId = "series-s-720-16gb";
                r.RecommendedTitle = "8GB VRAM + 16GB RAM · Series S 720p Quality + FG 2X (Leve)";
                r.Reason = "Qualidade visual FULL (sem cortes de cabelo/sombras) + EVICT 74% < ROOM 78% + 2 workers para 16 GB RAM.";
            }
            else if (ramRounded <= 20)
            {
                r.TierLabel = string.Format("{0} GB VRAM · {1} GB RAM (12GB+ / 16GB RAM)", vramRounded, ramRounded);
                r.RecommendedPresetId = "series-s-720-12g-16g";
                r.RecommendedTitle = "10–12GB+ VRAM + 16GB RAM · Series S 720p Quality + FG 2X";
                r.Reason = "Qualidade FULL + folga de VRAM (EVICT 76% < ROOM 82% / Catchup ON) mantendo RAM leve (2 workers) para 16 GB!";
            }
            else if (vramRounded >= 16)
            {
                r.TierLabel = string.Format("{0} GB VRAM · {1} GB RAM (High-End)", vramRounded, ramRounded);
                r.RecommendedPresetId = "series-x-1440-ultra";
                r.RecommendedTitle = "16GB+ VRAM Ultra · Series X 1440p + FG 2X";
                r.Reason = "Folga total de VRAM e RAM: 1440p nativo Series X, texturas máximas e EVICT 84% < ROOM 88%.";
            }
            else if (vramRounded >= 10)
            {
                r.TierLabel = string.Format("{0} GB VRAM · {1} GB RAM (Intermediário-Alto)", vramRounded, ramRounded);
                r.RecommendedPresetId = "series-x-1080-1440";
                r.RecommendedTitle = "10-12GB VRAM · Series X 1080->1440p + FG 2X";
                r.Reason = "Assets de Series X em qualidade FULL com Smart Evict 12GB e EVICT 76% < ROOM 84%.";
            }
            else
            {
                r.TierLabel = string.Format("{0} GB VRAM · {1} GB RAM (Recomendado 8GB)", vramRounded, ramRounded);
                r.RecommendedPresetId = "series-s-720-quality";
                r.RecommendedTitle = "8GB/32GB · Series S 720p Quality + FG 2X";
                r.Reason = "Fidelidade visual FULL (cabelo/bordas/sombras limpos) + Engine 29.05 + AMBIENT TILED + EVICT 74% < ROOM 80%!";
            }

            if (r.LowPagefileWarning)
            {
                r.Reason += string.Format("  ⚠ Pagefile baixo ({0:0.0} GB): aumente a Memória Virtual do Windows para 16–32 GB para evitar erros 0x8007000E!", r.PagefileGb);
            }

            return r;
        }
    }

    public static class DiskSpaceHelper
    {
        public static string CacheDriveLetter()
        {
            try
            {
                string root = System.IO.Path.GetPathRoot(LauncherConfig.VictoryHome);
                if (!string.IsNullOrEmpty(root)) return root.TrimEnd('\\');
            }
            catch { }
            return "C:";
        }

        public static double FreeCacheDriveGb()
        {
            try
            {
                string root = System.IO.Path.GetPathRoot(LauncherConfig.VictoryHome);
                var di = new DriveInfo(root);
                if (di.IsReady) return di.AvailableFreeSpace / (1024.0 * 1024.0 * 1024.0);
            }
            catch { }
            return 0.0;
        }

        public static double CacheUsedGb()
        {
            try
            {
                var roots = new List<string>();
                if (!string.IsNullOrEmpty(LauncherConfig.VictoryHome)) roots.Add(LauncherConfig.VictoryHome);
                string envHome = Environment.GetEnvironmentVariable("VICTORY_HOME");
                if (!string.IsNullOrEmpty(envHome)) roots.Add(envHome);
                string localVictory = System.IO.Path.Combine(
                    Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "victory");
                roots.Add(localVictory);
                string besideVictory = System.IO.Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "victory");
                roots.Add(besideVictory);

                string[] subNames = new[] { "cache", "shaders", "pipelines", "shader-cache" };
                var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                long total = 0;
                foreach (string r in roots)
                {
                    if (string.IsNullOrEmpty(r) || !Directory.Exists(r)) continue;
                    string normRoot = System.IO.Path.GetFullPath(r).TrimEnd('\\');
                    if (!seen.Add(normRoot)) continue;
                    foreach (string sub in subNames)
                    {
                        string dir = System.IO.Path.Combine(normRoot, sub);
                        if (!Directory.Exists(dir)) continue;
                        foreach (var f in Directory.EnumerateFiles(dir, "*", SearchOption.AllDirectories))
                        {
                            try { total += new FileInfo(f).Length; } catch { }
                        }
                    }
                    // Also count top-level .bin/.pso/.cache pipeline library files inside VictoryHome/data
                    string dataDir = System.IO.Path.Combine(normRoot, "data");
                    if (Directory.Exists(dataDir))
                    {
                        foreach (var f in Directory.EnumerateFiles(dataDir, "*", SearchOption.AllDirectories))
                        {
                            try
                            {
                                string ext = System.IO.Path.GetExtension(f).ToLowerInvariant();
                                if (ext == ".bin" || ext == ".pso" || ext == ".cache" || ext == ".dxil")
                                    total += new FileInfo(f).Length;
                            }
                            catch { }
                        }
                    }
                }
                return total / (1024.0 * 1024.0 * 1024.0);
            }
            catch { return 0.0; }
        }
    }

    public class ReleaseInfo
    {
        public string Tag = "";
        public string Version = "";
        public string ZipUrl = "";
        public string HtmlUrl = "";
        public string Notes = "";
        public bool IsNewer = false;
    }

    public static class GitHubUpdater
    {
        public static int CompareVersions(string a, string b)
        {
            string[] pa = Regex.Replace(a ?? "", @"^[^0-9]*", "").Split('.');
            string[] pb = Regex.Replace(b ?? "", @"^[^0-9]*", "").Split('.');
            int max = Math.Max(pa.Length, pb.Length);
            for (int i = 0; i < max; i++)
            {
                int va = 0;
                int vb = 0;
                if (i < pa.Length) int.TryParse(Regex.Match(pa[i], @"^\d+").Value, out va);
                if (i < pb.Length) int.TryParse(Regex.Match(pb[i], @"^\d+").Value, out vb);
                if (va != vb) return va.CompareTo(vb);
            }
            return 0;
        }

        private static string ExtractJsonString(string json, string key)
        {
            var m = Regex.Match(json, "\"" + Regex.Escape(key) + "\"\\s*:\\s*\"((?:\\\\.|[^\"\\\\])*)\"");
            if (!m.Success) return "";
            string val = m.Groups[1].Value;
            return val.Replace("\\r\\n", "\n").Replace("\\n", "\n").Replace("\\\"", "\"").Replace("\\\\", "\\");
        }

        private static ReleaseInfo CheckLatestViaWeb(string repo)
        {
            string latestUrl = "https://github.com/" + repo + "/releases/latest";
            string targetUrl = "";
            var req = (HttpWebRequest)WebRequest.Create(latestUrl);
            req.Method = "GET";
            req.UserAgent = "GTA6-XUMA-Launcher/" + AppMeta.Version;
            req.AllowAutoRedirect = false;
            req.Timeout = 12000;
            using (var resp = (HttpWebResponse)req.GetResponse())
            {
                int code = (int)resp.StatusCode;
                if (code == 301 || code == 302 || code == 303 || code == 307 || code == 308)
                {
                    targetUrl = resp.Headers["Location"] ?? "";
                }
                else if (resp.ResponseUri != null)
                {
                    targetUrl = resp.ResponseUri.AbsoluteUri;
                }
            }

            if (string.IsNullOrEmpty(targetUrl)) return null;
            if (targetUrl.StartsWith("/", StringComparison.Ordinal))
            {
                targetUrl = "https://github.com" + targetUrl;
            }
            var tagMatch = Regex.Match(targetUrl, @"/releases/tag/([^/?#]+)", RegexOptions.IgnoreCase);
            if (!tagMatch.Success) return null;

            string tag = Uri.UnescapeDataString(tagMatch.Groups[1].Value);
            var info = new ReleaseInfo
            {
                Tag = tag,
                Version = tag.TrimStart('v', 'V'),
                HtmlUrl = "https://github.com/" + repo + "/releases/tag/" + Uri.EscapeDataString(tag)
            };
            info.IsNewer = !string.IsNullOrEmpty(info.Version) && CompareVersions(info.Version, AppMeta.Version) > 0;

            try
            {
                string assetsUrl = "https://github.com/" + repo + "/releases/expanded_assets/" + Uri.EscapeDataString(tag);
                using (var wc = new WebClient())
                {
                    wc.Encoding = Encoding.UTF8;
                    wc.Headers.Add("User-Agent", "GTA6-XUMA-Launcher/" + AppMeta.Version);
                    string html = wc.DownloadString(assetsUrl);
                    var matches = Regex.Matches(html, "href=\"(/[^\"<>]+/releases/download/[^\"<>]+\\.zip)\"", RegexOptions.IgnoreCase);
                    foreach (Match m in matches)
                    {
                        string u = "https://github.com" + m.Groups[1].Value;
                        info.ZipUrl = u;
                        if (u.IndexOf("GTA6-XUMA", StringComparison.OrdinalIgnoreCase) >= 0) break;
                    }
                }
            }
            catch { }

            if (string.IsNullOrEmpty(info.ZipUrl))
            {
                info.ZipUrl = "https://github.com/" + repo + "/releases/download/" + Uri.EscapeDataString(tag) + "/GTA6-XUMA-" + Uri.EscapeDataString(tag) + ".zip";
            }

            if (info.IsNewer)
            {
                try
                {
                    using (var wc = new WebClient())
                    {
                        wc.Encoding = Encoding.UTF8;
                        wc.Headers.Add("User-Agent", "GTA6-XUMA-Launcher/" + AppMeta.Version);
                        wc.Headers.Add("Accept", "application/vnd.github+json");
                        string json = wc.DownloadString("https://api.github.com/repos/" + repo + "/releases/latest");
                        info.Notes = ExtractJsonString(json, "body");
                    }
                }
                catch { }
            }

            return info;
        }

        public static ReleaseInfo CheckLatest(string repoSlug)
        {
            string repo = (repoSlug ?? "").Trim().Trim('/');
            if (string.IsNullOrEmpty(repo) || repo.IndexOf('/') <= 0) return null;

            ServicePointManager.SecurityProtocol = (SecurityProtocolType)3072 | SecurityProtocolType.Tls12;
            try
            {
                var webInfo = CheckLatestViaWeb(repo);
                if (webInfo != null) return webInfo;
            }
            catch { }

            string apiUrl = "https://api.github.com/repos/" + repo + "/releases/latest";
            try
            {
                using (var wc = new WebClient())
                {
                    wc.Encoding = Encoding.UTF8;
                    wc.Headers.Add("User-Agent", "GTA6-XUMA-Launcher/" + AppMeta.Version);
                    wc.Headers.Add("Accept", "application/vnd.github+json");
                    string json = wc.DownloadString(apiUrl);

                    var info = new ReleaseInfo();
                    info.Tag = ExtractJsonString(json, "tag_name");
                    info.Version = info.Tag.TrimStart('v', 'V');
                    info.HtmlUrl = ExtractJsonString(json, "html_url");
                    info.Notes = ExtractJsonString(json, "body");

                    var zipMatches = Regex.Matches(json, "\"browser_download_url\"\\s*:\\s*\"([^\"]+\\.zip)\"", RegexOptions.IgnoreCase);
                    foreach (Match zm in zipMatches)
                    {
                        string u = zm.Groups[1].Value;
                        info.ZipUrl = u;
                        if (u.IndexOf("GTA6-XUMA", StringComparison.OrdinalIgnoreCase) >= 0) break;
                    }

                    info.IsNewer = !string.IsNullOrEmpty(info.Version) && CompareVersions(info.Version, AppMeta.Version) > 0;
                    return info;
                }
            }
            catch (WebException ex)
            {
                var httpResp = ex.Response as HttpWebResponse;
                if (httpResp != null && ((int)httpResp.StatusCode == 403 || (int)httpResp.StatusCode == 429))
                {
                    throw new Exception("Limite de consultas da API do GitHub atingido (HTTP 403). Tente novamente em alguns minutos.");
                }
                throw;
            }
        }
    }

    public class DiagnosticBundle
    {
        public string Title = "";
        public string Markdown = "";
        public string LatestLogPath = "";
        public string SanitizedLogTail = "";
        public string SanitizedSettings = "";
    }

    public static class PerformanceReportBuilder
    {
        public static string SanitizeText(string text)
        {
            if (string.IsNullOrEmpty(text)) return "";
            string s = Regex.Replace(text, @"[A-Za-z]:\\Users\\[^\\""\s]+", @"C:\Users\<USER>", RegexOptions.IgnoreCase);
            string user = Environment.UserName;
            if (!string.IsNullOrEmpty(user) && user.Length >= 3)
            {
                s = Regex.Replace(s, Regex.Escape(user), "<USER>", RegexOptions.IgnoreCase);
            }
            string machine = Environment.MachineName;
            if (!string.IsNullOrEmpty(machine) && machine.Length >= 3)
            {
                s = Regex.Replace(s, Regex.Escape(machine), "<PC>", RegexOptions.IgnoreCase);
            }
            return s;
        }

        private static string QueryWmiSingle(string query, string prop)
        {
            try
            {
                using (var searcher = new ManagementObjectSearcher(query))
                {
                    foreach (ManagementObject obj in searcher.Get())
                    {
                        if (obj[prop] != null) return obj[prop].ToString().Trim();
                    }
                }
            }
            catch { }
            return "";
        }

        public static DiagnosticBundle Build(HardwareReport hw, LauncherConfig cfg, string activeProfileSummary, string userNotes)
        {
            var bundle = new DiagnosticBundle();
            var sb = new StringBuilder();

            string gpuDriver = "";
            string gpuMode = "";
            try
            {
                using (var searcher = new ManagementObjectSearcher("SELECT Name, DriverVersion, CurrentHorizontalResolution, CurrentVerticalResolution, CurrentRefreshRate FROM Win32_VideoController"))
                {
                    foreach (ManagementObject obj in searcher.Get())
                    {
                        string name = (obj["Name"] ?? "").ToString().Trim();
                        if (name.IndexOf(hw.GpuName, StringComparison.OrdinalIgnoreCase) >= 0 ||
                            name.IndexOf("NVIDIA", StringComparison.OrdinalIgnoreCase) >= 0 ||
                            name.IndexOf("AMD", StringComparison.OrdinalIgnoreCase) >= 0 ||
                            name.IndexOf("Radeon", StringComparison.OrdinalIgnoreCase) >= 0)
                        {
                            gpuDriver = (obj["DriverVersion"] ?? "").ToString().Trim();
                            string w = (obj["CurrentHorizontalResolution"] ?? "").ToString();
                            string h = (obj["CurrentVerticalResolution"] ?? "").ToString();
                            string hz = (obj["CurrentRefreshRate"] ?? "").ToString();
                            if (!string.IsNullOrEmpty(w) && !string.IsNullOrEmpty(h))
                                gpuMode = string.Format("{0}x{1} @ {2}Hz", w, h, string.IsNullOrEmpty(hz) ? "?" : hz);
                            break;
                        }
                    }
                }
            }
            catch { }

            string cpuCores = QueryWmiSingle("SELECT NumberOfCores FROM Win32_Processor", "NumberOfCores");
            string cpuClock = QueryWmiSingle("SELECT MaxClockSpeed FROM Win32_Processor", "MaxClockSpeed");
            string osCaption = QueryWmiSingle("SELECT Caption FROM Win32_OperatingSystem", "Caption");
            string osBuild = QueryWmiSingle("SELECT BuildNumber FROM Win32_OperatingSystem", "BuildNumber");

            double freeRamGb = 0;
            double commitLimitGb = 0;
            double freeCommitGb = 0;
            try
            {
                using (var searcher = new ManagementObjectSearcher("SELECT FreePhysicalMemory, TotalVirtualMemorySize, FreeVirtualMemory FROM Win32_OperatingSystem"))
                {
                    foreach (ManagementObject obj in searcher.Get())
                    {
                        freeRamGb = Convert.ToDouble(obj["FreePhysicalMemory"]) / (1024.0 * 1024.0);
                        commitLimitGb = Convert.ToDouble(obj["TotalVirtualMemorySize"]) / (1024.0 * 1024.0);
                        freeCommitGb = Convert.ToDouble(obj["FreeVirtualMemory"]) / (1024.0 * 1024.0);
                        break;
                    }
                }
            }
            catch { }

            double freeDiskGb = DiskSpaceHelper.FreeCacheDriveGb();
            double cacheGb = DiskSpaceHelper.CacheUsedGb();

            bundle.Title = string.Format("[Perf] {0} ({1:0}GB) + {2:0}GB RAM — GTA6-XUMA v{3}",
                hw.GpuName, hw.VramGb, hw.RamGb, AppMeta.Version);

            sb.AppendLine("## Relatório de Desempenho — GTA6-XUMA v" + AppMeta.Version);
            sb.AppendLine("> Enviado com autorização explícita do usuário (dados pessoais e caminhos sanitizados).");
            sb.AppendLine();

            if (!string.IsNullOrWhiteSpace(userNotes))
            {
                sb.AppendLine("### Observações do Jogador");
                sb.AppendLine(SanitizeText(userNotes.Trim()));
                sb.AppendLine();
            }

            sb.AppendLine("### Hardware Completo");
            sb.AppendLine("| Componente | Especificação |");
            sb.AppendLine("| :--- | :--- |");
            sb.AppendLine("| **GPU** | " + hw.GpuName + " (~" + hw.VramGb.ToString("0.0") + " GB VRAM dedicada) |");
            if (!string.IsNullOrEmpty(gpuDriver)) sb.AppendLine("| **Driver GPU** | `" + gpuDriver + "` |");
            if (!string.IsNullOrEmpty(gpuMode)) sb.AppendLine("| **Monitor** | " + gpuMode + " |");
            sb.AppendLine(string.Format("| **CPU** | {0} ({1} cores / {2} threads{3}) |",
                hw.CpuName, string.IsNullOrEmpty(cpuCores) ? "?" : cpuCores, hw.Threads,
                string.IsNullOrEmpty(cpuClock) ? "" : (" @ " + cpuClock + " MHz")));
            sb.AppendLine(string.Format("| **RAM Física** | {0:0} GB total ({1:0.0} GB livres agora) |", hw.RamGb, freeRamGb));
            sb.AppendLine(string.Format("| **Commit / Pagefile** | {0:0.0} GB limite ({1:0.0} GB livres) |", commitLimitGb, freeCommitGb));
            sb.AppendLine(string.Format("| **Sistema Operacional** | {0} (Build {1}) |",
                string.IsNullOrEmpty(osCaption) ? Environment.OSVersion.ToString() : osCaption,
                string.IsNullOrEmpty(osBuild) ? "?" : osBuild));
            sb.AppendLine(string.Format("| **Disco / Cache** | Cache atual: {0:0.00} GB · Livre no disco: {1:0.0} GB |", cacheGb, freeDiskGb));
            sb.AppendLine();

            sb.AppendLine("### Perfil & Launcher");
            sb.AppendLine("- **Versão:** `GTA6-XUMA v" + AppMeta.Version + "`");
            sb.AppendLine("- **Resumo Ativo:** `" + SanitizeText(activeProfileSummary) + "`");
            sb.AppendLine("- **Recomendado pelo Analisador:** `" + hw.RecommendedTitle + "`");
            sb.AppendLine();

            // Parse latest play log metrics (check %LOCALAPPDATA%\victory\logs AND %VICTORY_HOME%\logs, any *.log)
            var logDirs = new List<string>();
            logDirs.Add(System.IO.Path.Combine(LauncherConfig.VictoryHome, "logs"));
            string envHome = Environment.GetEnvironmentVariable("VICTORY_HOME");
            if (!string.IsNullOrEmpty(envHome))
            {
                string envLogs = System.IO.Path.Combine(envHome.Trim(), "logs");
                if (!logDirs.Any(d => string.Equals(d, envLogs, StringComparison.OrdinalIgnoreCase)))
                    logDirs.Add(envLogs);
            }

            FileInfo latestLog = null;
            try
            {
                var allLogs = new List<FileInfo>();
                foreach (var ld in logDirs)
                {
                    if (!Directory.Exists(ld)) continue;
                    foreach (var p in Directory.GetFiles(ld, "*.log"))
                    {
                        var fi = new FileInfo(p);
                        if (fi.Length > 0) allLogs.Add(fi);
                    }
                }
                latestLog = allLogs
                    .OrderByDescending(f => f.Name.StartsWith("victory-nvidia-play-", StringComparison.OrdinalIgnoreCase) ? 1 : 0)
                    .ThenByDescending(f => f.LastWriteTime)
                    .FirstOrDefault();
            }
            catch { }

            sb.AppendLine("### Métricas da Última Gameplay");
            if (latestLog == null || !latestLog.Exists)
            {
                sb.AppendLine("_Nenhum log de gameplay encontrado ainda em `%LOCALAPPDATA%\\victory\\logs`._");
            }
            else
            {
                bundle.LatestLogPath = latestLog.FullName;
                sb.AppendLine(string.Format("- **Log analisado:** `{0}` ({1:0.0} MB · {2:dd/MM/yyyy HH:mm})",
                    latestLog.Name, latestLog.Length / (1024.0 * 1024.0), latestLog.LastWriteTime));

                string xumaLine = "";
                string slLine = "";
                string cardLimitsLine = "";
                string libLine = "";
                string refusedSummary = "";
                string lastProcmem = "";
                string lastCompilemem = "";
                string lastCardClock = "";
                string lastCardMeter = "";
                string lastThin = "";
                string lastHostCopies = "";
                double thinSum = 0;
                double thinMax = 0;
                int thinCount = 0;
                int oomCount = 0;
                var tailQueue = new Queue<string>();

                try
                {
                    using (var fs = new FileStream(latestLog.FullName, FileMode.Open, FileAccess.Read, FileShare.ReadWrite))
                    using (var sr = new StreamReader(fs, Encoding.UTF8))
                    {
                        string line;
                        while ((line = sr.ReadLine()) != null)
                        {
                            if (tailQueue.Count >= 220) tailQueue.Dequeue();
                            tailQueue.Enqueue(line);

                            if (xumaLine.Length == 0 && line.IndexOf("XUMA Stage 8 SDK attached", StringComparison.Ordinal) >= 0) xumaLine = line;
                            else if (slLine.Length == 0 && line.IndexOf("Streamline loaded", StringComparison.Ordinal) >= 0) slLine = line;
                            else if (cardLimitsLine.Length == 0 && line.IndexOf("card buffer limits", StringComparison.Ordinal) >= 0) cardLimitsLine = line;
                            else if (line.IndexOf("host pipeline library saved", StringComparison.Ordinal) >= 0) libLine = line;
                            else if (line.IndexOf("pipeline failures:", StringComparison.Ordinal) >= 0) refusedSummary = line;
                            else if (line.IndexOf("0x8007000e", StringComparison.OrdinalIgnoreCase) >= 0) oomCount++;
                            else if (line.IndexOf("process memory:", StringComparison.Ordinal) >= 0) lastProcmem = line;
                            else if (line.IndexOf("compile memory: process", StringComparison.Ordinal) >= 0) lastCompilemem = line;
                            else if (line.IndexOf("the card's clock per frame:", StringComparison.Ordinal) >= 0) lastCardClock = line;
                            else if (line.IndexOf("the card's time per frame by kind", StringComparison.Ordinal) >= 0) lastCardMeter = line;
                            else if (line.IndexOf("host copies in the card's memory:", StringComparison.Ordinal) >= 0) lastHostCopies = line;
                            else if (line.IndexOf("(VICTORY_THIN):", StringComparison.Ordinal) >= 0)
                            {
                                lastThin = line;
                                var m = Regex.Match(line, @"in\s+([0-9]+(?:\.[0-9]+)?)\s+ms");
                                if (m.Success)
                                {
                                    double msVal;
                                    if (double.TryParse(m.Groups[1].Value, System.Globalization.NumberStyles.Float, System.Globalization.CultureInfo.InvariantCulture, out msVal))
                                    {
                                        if (msVal > 5.0)
                                        {
                                            thinSum += msVal;
                                            thinCount++;
                                            if (msVal > thinMax) thinMax = msVal;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                catch (Exception ex)
                {
                    sb.AppendLine("- _Aviso ao ler log: " + SanitizeText(ex.Message) + "_");
                }

                if (thinCount > 0)
                    sb.AppendLine(string.Format("- **VICTORY_THIN (tradução CPU):** média `{0:0.0} ms` · pico `{1:0.0} ms` ({2} amostras)", thinSum / thinCount, thinMax, thinCount));
                if (oomCount > 0)
                    sb.AppendLine(string.Format("- **Erros 0x8007000E (OOM):** `{0}` ocorrências", oomCount));

                sb.AppendLine("```text");
                if (!string.IsNullOrEmpty(xumaLine)) sb.AppendLine(SanitizeText(xumaLine));
                if (!string.IsNullOrEmpty(slLine)) sb.AppendLine(SanitizeText(slLine));
                if (!string.IsNullOrEmpty(cardLimitsLine)) sb.AppendLine(SanitizeText(cardLimitsLine));
                if (!string.IsNullOrEmpty(lastCardClock)) sb.AppendLine(SanitizeText(lastCardClock));
                if (!string.IsNullOrEmpty(lastCardMeter)) sb.AppendLine(SanitizeText(lastCardMeter));
                if (!string.IsNullOrEmpty(lastThin)) sb.AppendLine(SanitizeText(lastThin));
                if (!string.IsNullOrEmpty(lastHostCopies)) sb.AppendLine(SanitizeText(lastHostCopies));
                if (!string.IsNullOrEmpty(lastProcmem)) sb.AppendLine(SanitizeText(lastProcmem));
                if (!string.IsNullOrEmpty(lastCompilemem)) sb.AppendLine(SanitizeText(lastCompilemem));
                if (!string.IsNullOrEmpty(refusedSummary)) sb.AppendLine(SanitizeText(refusedSummary));
                if (!string.IsNullOrEmpty(libLine)) sb.AppendLine(SanitizeText(libLine));
                sb.AppendLine("```");

                var tailSb = new StringBuilder();
                foreach (var tl in tailQueue) tailSb.AppendLine(SanitizeText(tl));
                bundle.SanitizedLogTail = tailSb.ToString();
            }

            // Include sanitized crash log summary if any crash happened
            try
            {
                string dataRoot = System.IO.Path.Combine(LauncherConfig.VictoryHome, "data");
                if (Directory.Exists(dataRoot))
                {
                    var crashFiles = new List<FileInfo>();
                    foreach (var td in Directory.EnumerateDirectories(dataRoot))
                    {
                        string cl = System.IO.Path.Combine(td, "crashes.log");
                        if (File.Exists(cl)) crashFiles.Add(new FileInfo(cl));
                        string tmpDir = System.IO.Path.Combine(td, "temp");
                        if (Directory.Exists(tmpDir))
                        {
                            foreach (var cf in Directory.GetFiles(tmpDir, "*.crash.log"))
                                crashFiles.Add(new FileInfo(cf));
                        }
                    }
                    var newestCrash = crashFiles.Where(f => f.Length > 0).OrderByDescending(f => f.LastWriteTime).FirstOrDefault();
                    if (newestCrash != null)
                    {
                        var crashLines = File.ReadAllLines(newestCrash.FullName).Reverse().Take(25).Reverse().ToArray();
                        sb.AppendLine();
                        sb.AppendLine(string.Format("### Último Crash Log (`{0}` · {1:dd/MM/yyyy HH:mm})", newestCrash.Name, newestCrash.LastWriteTime));
                        sb.AppendLine("```text");
                        foreach (var cln in crashLines) sb.AppendLine(SanitizeText(cln));
                        sb.AppendLine("```");
                    }
                }
            }
            catch { }

            // Sanitized victory-settings.txt
            if (File.Exists(LauncherConfig.VictorySettingsPath))
            {
                try
                {
                    string rawSettings = File.ReadAllText(LauncherConfig.VictorySettingsPath, Encoding.UTF8);
                    bundle.SanitizedSettings = SanitizeText(rawSettings);
                    sb.AppendLine();
                    sb.AppendLine("<details><summary>victory-settings.txt (sanitizado)</summary>");
                    sb.AppendLine();
                    sb.AppendLine("```ini");
                    sb.AppendLine(bundle.SanitizedSettings.Trim());
                    sb.AppendLine("```");
                    sb.AppendLine("</details>");
                }
                catch { }
            }

            bundle.Markdown = sb.ToString();
            return bundle;
        }
    }
    public class InputChoice
    {
        public string Value;
        public string Label;
        public string ShortLabel;

        public InputChoice(string value, string label, string shortLabel)
        {
            Value = value;
            Label = label;
            ShortLabel = shortLabel;
        }
    }

    public class DetectedControllerInfo
    {
        public string Kind;
        public string DisplayName;
        public string AccentHex;

        public DetectedControllerInfo(string kind, string displayName, string accentHex)
        {
            Kind = kind;
            DisplayName = displayName;
            AccentHex = accentHex;
        }
    }

    public static class ControllerDetector
    {
        public static readonly InputChoice[] ControlsChoices = new[]
        {
            new InputChoice("", "Automático (Detecta ativo)", "Auto"),
            new InputChoice("keyboard", "Teclado + Mouse", "Teclado+Mouse"),
            new InputChoice("xbox", "Xbox Controller (XInput)", "Xbox"),
            new InputChoice("playstation", "PlayStation (PS4 / PS5)", "PlayStation"),
            new InputChoice("nintendo", "Nintendo (Switch Pro / Joy-Con)", "Nintendo"),
            new InputChoice("generic", "Controle Genérico USB", "Genérico USB")
        };

        public static readonly InputChoice[] PromptsChoices = new[]
        {
            new InputChoice("", "Automático (Segue o controle)", "Auto"),
            new InputChoice("keys", "Teclado + Mouse (Teclas)", "Teclado+Mouse"),
            new InputChoice("xbox", "Xbox (A / B / X / Y)", "Xbox"),
            new InputChoice("playstation", "PlayStation (✕ / ○ / □ / △)", "PlayStation"),
            new InputChoice("nintendo", "Nintendo (B / A / Y / X)", "Nintendo"),
            new InputChoice("generic", "Genérico USB (1–12)", "Genérico USB")
        };

        public static int IndexOf(InputChoice[] list, string val)
        {
            string norm = (val ?? "").Trim().ToLowerInvariant();
            if (norm == "auto") norm = "";
            for (int i = 0; i < list.Length; i++)
            {
                if (list[i].Value == norm) return i;
            }
            return 0;
        }

        public static string ShortLabelOf(InputChoice[] list, string val)
        {
            return list[IndexOf(list, val)].ShortLabel;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct XInputGamepad
        {
            public ushort wButtons;
            public byte bLeftTrigger;
            public byte bRightTrigger;
            public short sThumbLX;
            public short sThumbLY;
            public short sThumbRX;
            public short sThumbRY;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct XInputState
        {
            public uint dwPacketNumber;
            public XInputGamepad Gamepad;
        }

        [DllImport("xinput1_4.dll", EntryPoint = "XInputGetState")]
        private static extern uint XInputGetState14(uint dwUserIndex, out XInputState pState);

        [DllImport("xinput9_1_0.dll", EntryPoint = "XInputGetState")]
        private static extern uint XInputGetState910(uint dwUserIndex, out XInputState pState);

        private static bool HasXInputController()
        {
            for (uint i = 0; i < 4; i++)
            {
                XInputState state;
                try
                {
                    if (XInputGetState14(i, out state) == 0) return true;
                }
                catch
                {
                    try
                    {
                        if (XInputGetState910(i, out state) == 0) return true;
                    }
                    catch { return false; }
                }
            }
            return false;
        }

        public static DetectedControllerInfo Detect()
        {
            bool hasSony = false;
            bool hasNintendo = false;
            bool hasGeneric = false;
            bool hasXbox = HasXInputController();

            try
            {
                using (var searcher = new ManagementObjectSearcher(
                    "SELECT Name, PNPDeviceID FROM Win32_PnPEntity WHERE Status='OK' AND (PNPDeviceID LIKE 'HID\\\\VID_%' OR PNPDeviceID LIKE 'USB\\\\VID_%')"))
                {
                    foreach (ManagementObject obj in searcher.Get())
                    {
                        string pnp = (obj["PNPDeviceID"] ?? "").ToString().ToUpperInvariant();
                        string name = (obj["Name"] ?? "").ToString();
                        string upper = name.ToUpperInvariant();

                        bool isGameHid = upper.IndexOf("GAME CONTROLLER", StringComparison.Ordinal) >= 0 ||
                                         upper.IndexOf("GAMEPAD", StringComparison.Ordinal) >= 0 ||
                                         upper.IndexOf("JOYSTICK", StringComparison.Ordinal) >= 0 ||
                                         upper.IndexOf("WIRELESS CONTROLLER", StringComparison.Ordinal) >= 0 ||
                                         upper.IndexOf("DUALSENSE", StringComparison.Ordinal) >= 0 ||
                                         upper.IndexOf("DUALSHOCK", StringComparison.Ordinal) >= 0 ||
                                         upper.IndexOf("PRO CONTROLLER", StringComparison.Ordinal) >= 0 ||
                                         upper.IndexOf("JOY-CON", StringComparison.Ordinal) >= 0 ||
                                         upper.IndexOf("CONTROLE", StringComparison.Ordinal) >= 0 ||
                                         upper.IndexOf("XBOX", StringComparison.Ordinal) >= 0;

                        if (pnp.IndexOf("VID_054C", StringComparison.Ordinal) >= 0 &&
                            (isGameHid || pnp.IndexOf("PID_05C4", StringComparison.Ordinal) >= 0 ||
                             pnp.IndexOf("PID_09CC", StringComparison.Ordinal) >= 0 ||
                             pnp.IndexOf("PID_0CE6", StringComparison.Ordinal) >= 0 ||
                             pnp.IndexOf("PID_0DF2", StringComparison.Ordinal) >= 0))
                        {
                            hasSony = true;
                        }
                        else if (pnp.IndexOf("VID_057E", StringComparison.Ordinal) >= 0 &&
                            (isGameHid || pnp.IndexOf("PID_2009", StringComparison.Ordinal) >= 0 ||
                             pnp.IndexOf("PID_2006", StringComparison.Ordinal) >= 0 ||
                             pnp.IndexOf("PID_2007", StringComparison.Ordinal) >= 0))
                        {
                            hasNintendo = true;
                        }
                        else if (isGameHid &&
                            pnp.IndexOf("VID_045E", StringComparison.Ordinal) < 0 &&
                            upper.IndexOf("XBOX", StringComparison.Ordinal) < 0 &&
                            upper.IndexOf("XINPUT", StringComparison.Ordinal) < 0)
                        {
                            hasGeneric = true;
                        }
                    }
                }
            }
            catch { }

            if (hasSony) return new DetectedControllerInfo("playstation", "PlayStation (PS4/PS5)", "#60A5FA");
            if (hasNintendo) return new DetectedControllerInfo("nintendo", "Nintendo Switch", "#F87171");
            if (hasXbox) return new DetectedControllerInfo("xbox", "Xbox (XInput)", "#34D399");
            if (hasGeneric) return new DetectedControllerInfo("generic", "Controle Genérico USB", "#FBBF24");
            return new DetectedControllerInfo("keyboard", "Teclado + Mouse", "#CBD5E1");
        }
    }

    public class LauncherConfig
    {
        public string GameExePath = "";
        public string PresetId = "series-s-720-quality";
        public string PlayerName = "Player";
        public string ControlsMode = "";
        public string PromptsLayout = "";
        public string GameLocale = "";
        public string LauncherLang = "";
        public string XumaBackend = "auto";
        public string XumaAmcMode = "auto";
        public string UpdateRepo = AppMeta.DefaultUpdateRepo;
        public bool SetupCompleted = false;
        public bool WarmupCompleted = false;
        public bool ShowDebugConsole = false;

        public static string VictoryHome
        {
            get
            {
                string local = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
                return System.IO.Path.Combine(local, "victory");
            }
        }

        public static string ConfigPath
        {
            get { return System.IO.Path.Combine(VictoryHome, "gta6-xuma-launcher.ini"); }
        }

        public static string VictorySettingsPath
        {
            get { return System.IO.Path.Combine(VictoryHome, "victory-settings.txt"); }
        }

        public static string BackupsDir
        {
            get { return System.IO.Path.Combine(VictoryHome, "save-backups"); }
        }

        public static Dictionary<string, string> ReadVictorySettingsMap()
        {
            var map = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
            try
            {
                if (File.Exists(VictorySettingsPath))
                {
                    foreach (var raw in File.ReadAllLines(VictorySettingsPath))
                    {
                        var line = raw.Trim();
                        if (line.Length == 0 || line.StartsWith("#")) continue;
                        int eq = line.IndexOf('=');
                        if (eq <= 0) continue;
                        string k = line.Substring(0, eq).Trim();
                        string v = line.Substring(eq + 1).Trim();
                        map[k] = v;
                    }
                }
            }
            catch { }
            return map;
        }

        public static LauncherConfig Load()
        {
            var cfg = new LauncherConfig();
            try
            {
                if (File.Exists(ConfigPath))
                {
                    foreach (var raw in File.ReadAllLines(ConfigPath))
                    {
                        var line = raw.Trim();
                        if (line.Length == 0 || line.StartsWith("#")) continue;
                        int eq = line.IndexOf('=');
                        if (eq <= 0) continue;
                        string k = line.Substring(0, eq).Trim();
                        string v = line.Substring(eq + 1).Trim();
                        if (k == "GAME_EXE") cfg.GameExePath = v;
                        else if (k == "PRESET") cfg.PresetId = (v == "series-s-626-maxfps" || v == "series-s-626-16gb") ? "series-s-720-16gb" : v;
                        else if (k == "GAMERTAG" && v.Length > 0) cfg.PlayerName = SanitizeGamertag(v);
                        else if (k == "CONTROLS") cfg.ControlsMode = NormalizeChoice(v);
                        else if (k == "PROMPTS") cfg.PromptsLayout = NormalizeChoice(v);
                        else if (k == "GAME_LOCALE") cfg.GameLocale = LocaleHelper.NormalizeLocale(v);
                        else if (k == "LAUNCHER_LANG") cfg.LauncherLang = LocaleHelper.NormalizeLocale(v);
                        else if (k == "XUMA_BACKEND" && v.Length > 0) cfg.XumaBackend = v.Trim().ToLowerInvariant();
                        else if (k == "XUMA_AMC" && v.Length > 0) cfg.XumaAmcMode = v.Trim().ToLowerInvariant();
                        else if (k == "UPDATE_REPO") cfg.UpdateRepo = v;
                        else if (k == "SETUP_DONE") cfg.SetupCompleted = (v == "1");
                        else if (k == "WARMUP_DONE") cfg.WarmupCompleted = (v == "1");
                        else if (k == "DEBUG_CONSOLE") cfg.ShowDebugConsole = (v == "1");
                    }
                }
            }
            catch { }

            if (string.IsNullOrWhiteSpace(cfg.UpdateRepo) && !string.IsNullOrWhiteSpace(AppMeta.DefaultUpdateRepo))
            {
                cfg.UpdateRepo = AppMeta.DefaultUpdateRepo;
            }

            // Sync with victory-settings.txt if user edited controls/prompts in F1 menu
            var vmap = ReadVictorySettingsMap();
            string vCtrl;
            if (vmap.TryGetValue("VICTORY_CONTROLS", out vCtrl))
            {
                cfg.ControlsMode = NormalizeChoice(vCtrl);
            }
            string vPrompts;
            if (vmap.TryGetValue("VICTORY_PROMPTS", out vPrompts))
            {
                cfg.PromptsLayout = NormalizeChoice(vPrompts);
            }
            string vLocale;
            if (vmap.TryGetValue("VICTORY_LOCALE", out vLocale))
            {
                cfg.GameLocale = LocaleHelper.NormalizeLocale(vLocale);
            }
            LocaleHelper.ApplyUiLang(cfg.LauncherLang);
            return cfg;
        }

        public static string NormalizeChoice(string raw)
        {
            string s = (raw ?? "").Trim().ToLowerInvariant();
            if (s == "auto") return "";
            return s;
        }

        public static string SanitizeGamertag(string raw)
        {
            if (string.IsNullOrWhiteSpace(raw)) return "Player";
            string s = Regex.Replace(raw.Trim(), @"[\r\n""=]", "");
            if (s.Length > 15) s = s.Substring(0, 15).Trim();
            return s.Length > 0 ? s : "Player";
        }

        public void Save()
        {
            try
            {
                Directory.CreateDirectory(VictoryHome);
                var sb = new StringBuilder();
                sb.AppendLine("# GTA6-XUMA Launcher Configuration");
                sb.AppendLine("GAME_EXE=" + (GameExePath ?? ""));
                sb.AppendLine("PRESET=" + (PresetId ?? "series-s-720-quality"));
                sb.AppendLine("GAMERTAG=" + SanitizeGamertag(PlayerName));
                sb.AppendLine("CONTROLS=" + NormalizeChoice(ControlsMode));
                sb.AppendLine("PROMPTS=" + NormalizeChoice(PromptsLayout));
                sb.AppendLine("GAME_LOCALE=" + LocaleHelper.NormalizeLocale(GameLocale));
                sb.AppendLine("LAUNCHER_LANG=" + LocaleHelper.NormalizeLocale(LauncherLang));
                sb.AppendLine("XUMA_BACKEND=" + (string.IsNullOrWhiteSpace(XumaBackend) ? "auto" : XumaBackend.Trim().ToLowerInvariant()));
                sb.AppendLine("XUMA_AMC=" + (string.IsNullOrWhiteSpace(XumaAmcMode) ? "auto" : XumaAmcMode.Trim().ToLowerInvariant()));
                sb.AppendLine("UPDATE_REPO=" + (UpdateRepo ?? "").Trim());
                sb.AppendLine("SETUP_DONE=" + (SetupCompleted ? "1" : "0"));
                sb.AppendLine("WARMUP_DONE=" + (WarmupCompleted ? "1" : "0"));
                sb.AppendLine("DEBUG_CONSOLE=" + (ShowDebugConsole ? "1" : "0"));
                File.WriteAllText(ConfigPath, sb.ToString(), Encoding.UTF8);
            }
            catch { }
        }
    }

    public class PresetSpec
    {
        public string Id;
        public string Title;
        public string Subtitle;
        public string Badge;
        public string ConsoleProfile;
        public string SeriesSRes;
        public string SeriesXRes;
        public string DlssMode;
        public string FrameGen;
        public string TexPassMs;
        public string TexStageMs;
        public string TexCatchup;
        public string EvictPct;
        public string EvictLowPct;
        public string RoomPct;
        public string Specular;
        public string VrsMode;
        public string ShadowMax;
        public string SmallCull;
        public string LodScale;
        public string QuietWaits;
        public bool IsCustom;

        public static readonly PresetSpec[] All = new[]
        {
            new PresetSpec
            {
                Id = "series-s-720-16gb",
                Title = "8GB VRAM + 16GB RAM · Series S 720p Quality + FG 2X (Leve)",
                Subtitle = "720p DLSS Quality · Visual FULL · Held Levels + ReBAR + Decoupled CPU/GPU",
                Badge = "8GB / 16GB",
                ConsoleProfile = "series-s",
                SeriesSRes = "720",
                SeriesXRes = "1080to1440",
                DlssMode = "quality",
                FrameGen = "2",
                TexPassMs = "auto",
                TexStageMs = "16",
                TexCatchup = "1",
                EvictPct = "74",
                EvictLowPct = "64",
                RoomPct = "80",
                Specular = "",
                VrsMode = "",
                ShadowMax = "",
                SmallCull = "",
                LodScale = "",
                QuietWaits = "",
                IsCustom = false
            },
            new PresetSpec
            {
                Id = "series-s-720-12g-16g",
                Title = "10–12GB+ VRAM + 16GB RAM · Series S 720p Quality + FG 2X",
                Subtitle = "720p -> 1080p DLSS Quality · Visual FULL · EVICT 76% < ROOM 82% · 16GB RAM",
                Badge = "12GB / 16GB",
                ConsoleProfile = "series-s",
                SeriesSRes = "720",
                SeriesXRes = "1080to1440",
                DlssMode = "quality",
                FrameGen = "2",
                TexPassMs = "auto",
                TexStageMs = "20",
                TexCatchup = "1",
                EvictPct = "76",
                EvictLowPct = "68",
                RoomPct = "82",
                Specular = "",
                VrsMode = "",
                ShadowMax = "",
                SmallCull = "",
                LodScale = "",
                QuietWaits = "",
                IsCustom = false
            },
            new PresetSpec
            {
                Id = "series-s-720-quality",
                Title = "8GB VRAM + 32GB RAM · Series S 720p Quality + FG 2X",
                Subtitle = "720p DLSS Quality · Visual FULL · Held Levels + ReBAR + Decoupled CPU/GPU",
                Badge = "8GB / 32GB",
                ConsoleProfile = "series-s",
                SeriesSRes = "720",
                SeriesXRes = "1080to1440",
                DlssMode = "quality",
                FrameGen = "2",
                TexPassMs = "auto",
                TexStageMs = "16",
                TexCatchup = "1",
                EvictPct = "74",
                EvictLowPct = "64",
                RoomPct = "80",
                Specular = "",
                VrsMode = "",
                ShadowMax = "",
                SmallCull = "",
                LodScale = "",
                QuietWaits = "",
                IsCustom = false
            },
            new PresetSpec
            {
                Id = "series-x-1080-1440",
                Title = "10–12GB VRAM · Series X 1080p->1440p + FG 2X",
                Subtitle = "1080p -> 1440p DLSS Balanced · Visual FULL · Smart Evict 12GB · EVICT 76% < ROOM 84%",
                Badge = "10–12GB+",
                ConsoleProfile = "series-x",
                SeriesSRes = "720",
                SeriesXRes = "1080to1440",
                DlssMode = "balanced",
                FrameGen = "2",
                TexPassMs = "auto",
                TexStageMs = "16",
                TexCatchup = "0",
                EvictPct = "76",
                EvictLowPct = "68",
                RoomPct = "84",
                Specular = "",
                VrsMode = "",
                ShadowMax = "",
                SmallCull = "",
                LodScale = "",
                QuietWaits = "",
                IsCustom = false
            },
            new PresetSpec
            {
                Id = "series-x-1440-ultra",
                Title = "16GB+ VRAM Ultra · Series X 1440p Quality + FG 2X",
                Subtitle = "1440p Nativo DLSS Quality · EVICT 84% < ROOM 88% · Texturas Máximas",
                Badge = "16GB+ ULTRA",
                ConsoleProfile = "series-x",
                SeriesSRes = "720",
                SeriesXRes = "1440",
                DlssMode = "quality",
                FrameGen = "2",
                TexPassMs = "16",
                TexStageMs = "24",
                TexCatchup = "1",
                EvictPct = "84",
                EvictLowPct = "76",
                RoomPct = "88",
                Specular = "",
                VrsMode = "",
                ShadowMax = "",
                SmallCull = "",
                LodScale = "",
                QuietWaits = "",
                IsCustom = false
            },
            new PresetSpec
            {
                Id = "custom",
                Title = "Personalizado (Custom / Ajustes do F1)",
                Subtitle = "Mantém intactas todas as configurações editadas no menu F1 in-game",
                Badge = "CUSTOM",
                ConsoleProfile = "series-s",
                SeriesSRes = "720",
                SeriesXRes = "1080to1440",
                DlssMode = "quality",
                FrameGen = "2",
                TexPassMs = "auto",
                TexStageMs = "16",
                TexCatchup = "0",
                EvictPct = "74",
                EvictLowPct = "66",
                RoomPct = "80",
                Specular = "",
                VrsMode = "",
                ShadowMax = "",
                SmallCull = "",
                LodScale = "",
                QuietWaits = "",
                IsCustom = true
            }
        };

        public static PresetSpec ById(string id)
        {
            return All.FirstOrDefault(p => p.Id == id) ?? All[1];
        }
    }

    public class MainWindow : Window
    {
        private LauncherConfig _cfg;
        private string _engineDir;
        private string _victoryExe;
        private Process _activeProcess;
        private bool _isWarming = false;
        private bool _isDownloadingSdk = false;
        private bool _isRunningGame = false;
        private bool _isUpdating = false;
        private bool _syncingUi = false;
        private bool _detectingController = false;
        private DispatcherTimer _controllerTimer;
        private DetectedControllerInfo _detectedController = new DetectedControllerInfo("keyboard", "Teclado + Mouse", "#CBD5E1");
        private HardwareReport _hwReport = new HardwareReport();
        private ReleaseInfo _availableRelease = null;

        // UI Elements
        private Image _heroImage;
        private TextBlock _gamePathLabel;
        private TextBlock _activeProfileLabel;
        private TextBlock _topPlayerText;
        private TextBlock _statusTitle;
        private TextBlock _statusSub;
        private ProgressBar _progressBar;
        private Border _progressDrawer;
        private Button _cancelTaskBtn;
        private Button _playBtn;
        private TextBlock _playBtnText;
        private Button _warmBtn;
        private Button _savesBtn;
        private ComboBox _presetBox;
        private ComboBox _controlsBox;
        private ComboBox _promptsBox;
        private ComboBox _gameLangBox;
        private LocaleHelper.LocaleChoice[] _gameLocaleChoices;
        private LocaleHelper.LocaleChoice[] _uiLangChoices;
        private TextBlock _detectedInputText;
        private Ellipse _detectedInputDot;

        // Hardware recommendation, Pagefile Advisor & Update banners
        private TextBlock _hwRecTitleText;
        private TextBlock _hwRecSubText;
        private Button _hwApplyRecBtn;
        private Border _pagefileBanner;
        private TextBlock _pagefileBannerTitle;
        private TextBlock _pagefileBannerSub;
        private Button _pagefileOpenBtn;
        private Border _updateBanner;
        private TextBlock _updateBannerTitle;
        private TextBlock _updateBannerSub;
        private Button _updateNowBtn;

        // Hardware & readiness cards
        private TextBlock _cardGpuVal;
        private TextBlock _cardCpuVal;
        private TextBlock _cardDlssVal;
        private TextBlock _cardWarmVal;
        private Border _dlssCard;
        private Button _dlssInstallBtn;

        // Wizard overlay
        private Grid _wizardOverlay;
        private int _wizardStep = 0;
        private TextBlock _wizStepBadge;
        private TextBlock _wizTitle;
        private TextBlock _wizDesc;
        private TextBox _wizPathBox;
        private TextBlock _wizDetectHint;
        private StackPanel _wizStep1Panel;
        private StackPanel _wizStep2Panel;
        private StackPanel _wizStep3Panel;
        private ComboBox _wizPresetBox;
        private ComboBox _wizControlsBox;
        private ComboBox _wizPromptsBox;
        private TextBlock _wizHwRecText;
        private TextBlock _wizDiskInfoText;
        private TextBox _wizPlayerBox;
        private TextBlock _wizDlssStatus;
        private Button _wizDlssBtn;
        private Button _wizBackBtn;
        private Button _wizNextBtn;

        // Settings overlay
        private Grid _settingsOverlay;
        private TextBox _setPathBox;
        private TextBox _setPlayerBox;
        private TextBox _setRepoBox;
        private TextBlock _setUpdateStatus;
        private ComboBox _setControlsBox;
        private ComboBox _setPromptsBox;
        private ComboBox _setGameLangBox;
        private ComboBox _setBackendBox;
        private ComboBox _setXamcBox;
        private static readonly string[] XumaBackendValues = { "auto", "d3d12", "vulkan", "custom" };
        private static readonly string[] XumaBackendLabels = { "AUTO (Benchmark + Hardware)", "D3D12 (DirectX 12)", "VULKAN (Vulkan 1.3)", "CUSTOM" };
        private static readonly string[] XumaAmcValues = { "auto", "balanced", "performance", "compatibility" };
        private static readonly string[] XumaAmcLabels = { "AUTO (Recomendado)", "BALANCED (8 GB VRAM)", "PERFORMANCE (12+ GB VRAM)", "COMPATIBILITY (v2.11.0 Padrão)" };
        private ComboBox _setUiLangBox;
        private TextBlock _setDetectedHint;
        private CheckBox _setDebugChk;

        // Save Manager overlay
        private Grid _savesOverlay;
        private TextBlock _savesInfoText;
        private TextBox _backupLabelBox;
        private StackPanel _backupsListPanel;

        // Performance Report overlay (Opt-In)
        private Grid _reportOverlay;
        private CheckBox _repConsentChk;
        private TextBox _repNotesBox;
        private TextBox _repPreviewBox;
        private TextBlock _repStatusText;
        private Button _repSendGitHubBtn;
        private Button _repExportZipBtn;
        private Button _repCopyBtn;
        private DiagnosticBundle _lastBundle;

        private static SolidColorBrush BrushHex(string hex)
        {
            return (SolidColorBrush)(new BrushConverter().ConvertFrom(hex));
        }

        public MainWindow()
        {
            _engineDir = AppDomain.CurrentDomain.BaseDirectory.TrimEnd('\\');
            _victoryExe = FindVictoryExe(_engineDir);
            _cfg = LauncherConfig.Load();

            Title = "GTA6-XUMA";
            Width = 1100;
            Height = 840;
            MinWidth = 980;
            MinHeight = 760;
            WindowStartupLocation = WindowStartupLocation.CenterScreen;
            WindowStyle = WindowStyle.None;
            AllowsTransparency = true;
            Background = Brushes.Transparent;
            ResizeMode = ResizeMode.CanMinimize;

            BuildUi();
            Loaded += OnLoaded;
            Closed += (s, e) => { if (_controllerTimer != null) _controllerTimer.Stop(); };
        }

        private static string FindVictoryExe(string dir)
        {
            string[] candidates = new[]
            {
                System.IO.Path.Combine(dir, "xuma-runtime.exe"),
                System.IO.Path.Combine(dir, "victory-xuma.exe"),
                System.IO.Path.Combine(dir, "victory.exe"),
                System.IO.Path.Combine(dir, "..", "victory-xuma", "target", "release", "victory.exe"),
            };
            foreach (var c in candidates)
            {
                try
                {
                    string full = System.IO.Path.GetFullPath(c);
                    if (File.Exists(full)) return full;
                }
                catch { }
            }
            return System.IO.Path.Combine(dir, "xuma-runtime.exe");
        }

        private void BuildUi()
        {
            var outer = new Border
            {
                CornerRadius = new CornerRadius(14),
                Background = BrushHex("#0D1117"),
                BorderBrush = BrushHex("#2A3244"),
                BorderThickness = new Thickness(1),
                ClipToBounds = true,
                Margin = new Thickness(12),
                Effect = new DropShadowEffect
                {
                    BlurRadius = 26,
                    ShadowDepth = 6,
                    Opacity = 0.72,
                    Color = Colors.Black
                }
            };

            var rootGrid = new Grid();
            outer.Child = rootGrid;

            var mainLayout = new Grid();
            mainLayout.RowDefinitions.Add(new RowDefinition { Height = new GridLength(325) }); // Hero Banner
            mainLayout.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });     // Action Bar
            mainLayout.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) }); // Controls + Cards + Progress + Tips
            mainLayout.RowDefinitions.Add(new RowDefinition { Height = new GridLength(36) });  // Footer
            rootGrid.Children.Add(mainLayout);

            // ---------------- ROW 0: STEAM-STYLE HERO BANNER ----------------
            var heroGrid = new Grid { ClipToBounds = true };
            Grid.SetRow(heroGrid, 0);

            heroGrid.Children.Add(new Border
            {
                Background = new LinearGradientBrush(
                    (Color)ColorConverter.ConvertFromString("#1D1036"),
                    (Color)ColorConverter.ConvertFromString("#0D1117"),
                    new Point(0, 0), new Point(1, 1))
            });

            _heroImage = new Image
            {
                Stretch = Stretch.UniformToFill,
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center
            };
            RenderOptions.SetBitmapScalingMode(_heroImage, BitmapScalingMode.HighQuality);
            heroGrid.Children.Add(_heroImage);

            heroGrid.Children.Add(new Border
            {
                Background = new LinearGradientBrush
                {
                    StartPoint = new Point(0, 0),
                    EndPoint = new Point(0, 1),
                    GradientStops = new GradientStopCollection
                    {
                        new GradientStop((Color)ColorConverter.ConvertFromString("#B0090D14"), 0.0),
                        new GradientStop((Color)ColorConverter.ConvertFromString("#18090D14"), 0.25),
                        new GradientStop((Color)ColorConverter.ConvertFromString("#350D1117"), 0.62),
                        new GradientStop((Color)ColorConverter.ConvertFromString("#E80D1117"), 0.88),
                        new GradientStop((Color)ColorConverter.ConvertFromString("#FF0D1117"), 1.0)
                    }
                }
            });

            // Draggable Top Bar with Brand + Clickable Player Profile Pill + Window Controls
            var topBar = new DockPanel
            {
                Height = 42,
                VerticalAlignment = VerticalAlignment.Top,
                Background = Brushes.Transparent,
                Margin = new Thickness(18, 8, 14, 0)
            };
            topBar.MouseLeftButtonDown += (s, e) => { if (e.ChangedButton == MouseButton.Left) DragMove(); };

            var brandPanel = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
            var logoPill = new Border
            {
                CornerRadius = new CornerRadius(6),
                Padding = new Thickness(8, 3, 8, 3),
                Margin = new Thickness(0, 0, 10, 0),
                Background = new LinearGradientBrush(
                    (Color)ColorConverter.ConvertFromString("#FF2E93"),
                    (Color)ColorConverter.ConvertFromString("#FF7A18"),
                    0)
            };
            logoPill.Child = new TextBlock
            {
                Text = "GTA6-XUMA",
                FontFamily = new FontFamily("Segoe UI"),
                FontWeight = FontWeights.Black,
                FontSize = 11.5,
                Foreground = Brushes.White
            };
            brandPanel.Children.Add(logoPill);
            brandPanel.Children.Add(new TextBlock
            {
                Text = "XUMA STAGE 8  ·  PC LAUNCHER v" + AppMeta.Version,
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 11,
                Foreground = BrushHex("#D8E1EE"),
                VerticalAlignment = VerticalAlignment.Center
            });
            DockPanel.SetDock(brandPanel, Dock.Left);
            topBar.Children.Add(brandPanel);

            var topRight = new StackPanel { Orientation = Orientation.Horizontal, HorizontalAlignment = HorizontalAlignment.Right, VerticalAlignment = VerticalAlignment.Center };

            // Opt-in Performance Report Pill
            var repBtn = new Button
            {
                Height = 28,
                Padding = new Thickness(10, 0, 10, 0),
                Margin = new Thickness(0, 0, 8, 0),
                Cursor = Cursors.Hand,
                ToolTip = "Enviar relatório opcional de hardware e desempenho (com autorização prévia) para melhorar o GTA6-XUMA",
                Content = new TextBlock
                {
                    Text = "📊  REPORTAR",
                    FontFamily = new FontFamily("Segoe UI Semibold"),
                    FontSize = 11,
                    Foreground = BrushHex("#34D399")
                }
            };
            repBtn.Template = MakeRoundedButtonTemplate(6, "#990D241C", "#CC153A2E", "#CC0A1C16");
            repBtn.Click += (s, e) => OpenReportOverlay();
            topRight.Children.Add(repBtn);

            // Check for Updates Pill
            var updBtn = new Button
            {
                Height = 28,
                Padding = new Thickness(10, 0, 10, 0),
                Margin = new Thickness(0, 0, 8, 0),
                Cursor = Cursors.Hand,
                ToolTip = "Verificar atualizações do GTA6-XUMA no GitHub",
                Content = new TextBlock
                {
                    Text = "🔄  ATUALIZAR",
                    FontFamily = new FontFamily("Segoe UI Semibold"),
                    FontSize = 11,
                    Foreground = BrushHex("#93C5FD")
                }
            };
            updBtn.Template = MakeRoundedButtonTemplate(6, "#990E1A2B", "#CC1B314E", "#CC112034");
            updBtn.Click += async (s, e) => await CheckForUpdatesAsync(true);
            topRight.Children.Add(updBtn);

            // Clickable Player Name / Gamertag Pill
            var playerBtn = new Button
            {
                Height = 28,
                Padding = new Thickness(11, 0, 11, 0),
                Margin = new Thickness(0, 0, 10, 0),
                Cursor = Cursors.Hand,
                ToolTip = "Clique para alterar o nome da conta (Gamertag)"
            };
            playerBtn.Template = MakeRoundedButtonTemplate(6, "#990E1624", "#CC1E2C42", "#CC141E2E");
            _topPlayerText = new TextBlock
            {
                Text = "👤  " + _cfg.PlayerName,
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 11.5,
                Foreground = BrushHex("#E2E8F0")
            };
            playerBtn.Content = _topPlayerText;
            playerBtn.Click += (s, e) => OpenSettingsOverlay(true);
            topRight.Children.Add(playerBtn);

            var btnMin = MakeWindowBtn("─", "#24FFFFFF", "#44FFFFFF");
            btnMin.Click += (s, e) => WindowState = WindowState.Minimized;
            var btnClose = MakeWindowBtn("✕", "#24FFFFFF", "#D9383A");
            btnClose.Margin = new Thickness(6, 0, 0, 0);
            btnClose.Click += (s, e) => Close();
            topRight.Children.Add(btnMin);
            topRight.Children.Add(btnClose);
            DockPanel.SetDock(topRight, Dock.Right);
            topBar.Children.Add(topRight);
            heroGrid.Children.Add(topBar);

            // Hero Bottom-Left Title Block
            var heroTitleStack = new StackPanel
            {
                VerticalAlignment = VerticalAlignment.Bottom,
                HorizontalAlignment = HorizontalAlignment.Left,
                Margin = new Thickness(28, 0, 28, 16)
            };
            var badgesRow = new StackPanel { Orientation = Orientation.Horizontal, Margin = new Thickness(0, 0, 0, 8) };
            badgesRow.Children.Add(MakeBadge("SCARLETT ENGINE", "#1F6FEB"));
            badgesRow.Children.Add(MakeBadge("REBAR + XUMA S8", "#10B981"));
            badgesRow.Children.Add(MakeBadge("DLSS + FG 2X", "#DB2777"));
            heroTitleStack.Children.Add(badgesRow);

            heroTitleStack.Children.Add(new TextBlock
            {
                Text = "Grand Theft Auto VI",
                FontFamily = new FontFamily("Segoe UI"),
                FontWeight = FontWeights.Bold,
                FontSize = 34,
                Foreground = Brushes.White,
                Effect = new DropShadowEffect { BlurRadius = 14, ShadowDepth = 2, Opacity = 0.85, Color = Colors.Black }
            });
            _gamePathLabel = new TextBlock
            {
                Text = "Localizando game_scarlett_master.exe...",
                FontFamily = new FontFamily("Segoe UI"),
                FontSize = 12,
                Foreground = BrushHex("#9FB0C8"),
                Margin = new Thickness(0, 3, 0, 0)
            };
            heroTitleStack.Children.Add(_gamePathLabel);

            var activeProfilePill = new Border
            {
                CornerRadius = new CornerRadius(6),
                Background = BrushHex("#CC0D1624"),
                BorderBrush = BrushHex("#2B4162"),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(10, 4, 10, 4),
                Margin = new Thickness(0, 8, 0, 0),
                HorizontalAlignment = HorizontalAlignment.Left
            };
            _activeProfileLabel = new TextBlock
            {
                Text = "PERFIL ATUAL: carregando...",
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 11.5,
                Foreground = BrushHex("#E2E8F0")
            };
            activeProfilePill.Child = _activeProfileLabel;
            heroTitleStack.Children.Add(activeProfilePill);

            heroGrid.Children.Add(heroTitleStack);
            mainLayout.Children.Add(heroGrid);

            // ---------------- ROW 1: STEAM-STYLE ACTION BAR ----------------
            var actionBarBorder = new Border
            {
                Background = BrushHex("#131924"),
                BorderBrush = BrushHex("#232C3D"),
                BorderThickness = new Thickness(0, 1, 0, 1),
                Padding = new Thickness(28, 13, 28, 13)
            };
            Grid.SetRow(actionBarBorder, 1);

            var actionDock = new DockPanel();
            var leftActions = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };

            _playBtn = new Button
            {
                Width = 186,
                Height = 46,
                Cursor = Cursors.Hand,
                BorderThickness = new Thickness(0)
            };
            _playBtn.Template = MakeRoundedButtonTemplate(8, "#22C55E", "#2AD668", "#16A34A");
            _playBtnText = new TextBlock
            {
                Text = "▶   JOGAR",
                FontFamily = new FontFamily("Segoe UI"),
                FontWeight = FontWeights.Bold,
                FontSize = 16,
                Foreground = Brushes.White
            };
            _playBtn.Content = _playBtnText;
            _playBtn.Click += async (s, e) => await LaunchGameAsync();
            leftActions.Children.Add(_playBtn);

            _warmBtn = new Button
            {
                Height = 46,
                Padding = new Thickness(15, 0, 15, 0),
                Margin = new Thickness(10, 0, 0, 0),
                Cursor = Cursors.Hand,
                ToolTip = "Warm-Up Rápido (~1–2 min · precisa ~2 GB livres no disco do cache). Para Warm-Up Completo (~10 GB livres), use CONFIG.",
                Content = new TextBlock
                {
                    Text = "⚡  WARM-UP RÁPIDO (~2GB)",
                    FontFamily = new FontFamily("Segoe UI Semibold"),
                    FontSize = 12,
                    Foreground = BrushHex("#E2E8F0")
                }
            };
            _warmBtn.Template = MakeRoundedButtonTemplate(8, "#1E293B", "#2B3B55", "#172030");
            _warmBtn.Click += async (s, e) => await RunWarmupAsync(false, false);
            leftActions.Children.Add(_warmBtn);

            _savesBtn = new Button
            {
                Height = 46,
                Padding = new Thickness(15, 0, 15, 0),
                Margin = new Thickness(10, 0, 0, 0),
                Cursor = Cursors.Hand,
                ToolTip = "Gerenciar, fazer backup, importar e exportar Save Games",
                Content = new TextBlock
                {
                    Text = "💾  SAVES",
                    FontFamily = new FontFamily("Segoe UI Semibold"),
                    FontSize = 12.5,
                    Foreground = BrushHex("#93C5FD")
                }
            };
            _savesBtn.Template = MakeRoundedButtonTemplate(8, "#17253B", "#213655", "#111C2D");
            _savesBtn.Click += (s, e) => OpenSavesOverlay();
            leftActions.Children.Add(_savesBtn);

            DockPanel.SetDock(leftActions, Dock.Left);
            actionDock.Children.Add(leftActions);

            var rightActions = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                HorizontalAlignment = HorizontalAlignment.Right,
                VerticalAlignment = VerticalAlignment.Center
            };

            var presetStack = new StackPanel { Margin = new Thickness(0, 0, 10, 0) };
            presetStack.Children.Add(new TextBlock
            {
                Text = LocaleHelper.T("PRESET GRÁFICO", "GRAPHICS PRESET", "PERFIL GRÁFICO"),
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 9.5,
                Foreground = BrushHex("#7E90AA"),
                Margin = new Thickness(2, 0, 0, 2)
            });
            _presetBox = new ComboBox
            {
                Width = 275,
                Height = 32,
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 11.5,
                VerticalContentAlignment = VerticalAlignment.Center
            };
            foreach (var p in PresetSpec.All) _presetBox.Items.Add(p.Title);
            _presetBox.SelectedIndex = Array.FindIndex(PresetSpec.All, p => p.Id == _cfg.PresetId);
            if (_presetBox.SelectedIndex < 0) _presetBox.SelectedIndex = 1;
            _presetBox.SelectionChanged += (s, e) =>
            {
                if (_syncingUi || _presetBox.SelectedIndex < 0) return;
                var chosen = PresetSpec.All[_presetBox.SelectedIndex];
                _cfg.PresetId = chosen.Id;
                _cfg.Save();
                if (!chosen.IsCustom)
                {
                    WriteVictorySettings(chosen);
                }
                else
                {
                    UpdateVictorySettingKeys();
                }
                UpdateActiveProfileBanner();
            };
            presetStack.Children.Add(_presetBox);
            rightActions.Children.Add(presetStack);

            var cfgBtn = new Button
            {
                Height = 42,
                Padding = new Thickness(13, 0, 13, 0),
                Cursor = Cursors.Hand,
                VerticalAlignment = VerticalAlignment.Bottom,
                Content = new TextBlock
                {
                    Text = LocaleHelper.T("⚙  CONFIG", "⚙  SETTINGS", "⚙  AJUSTES"),
                    FontFamily = new FontFamily("Segoe UI Semibold"),
                    FontSize = 12,
                    Foreground = BrushHex("#CBD5E1")
                }
            };
            cfgBtn.Template = MakeRoundedButtonTemplate(8, "#1E2636", "#2A354B", "#161D2A");
            cfgBtn.Click += (s, e) => OpenSettingsOverlay(false);
            rightActions.Children.Add(cfgBtn);

            DockPanel.SetDock(rightActions, Dock.Right);
            actionDock.Children.Add(rightActions);

            actionBarBorder.Child = actionDock;
            mainLayout.Children.Add(actionBarBorder);

            // ---------------- ROW 2: PROGRESS DRAWER + HARDWARE CARDS + TIPS ----------------
            var contentStack = new StackPanel { Margin = new Thickness(28, 16, 28, 12) };
            Grid.SetRow(contentStack, 2);

            _progressDrawer = new Border
            {
                CornerRadius = new CornerRadius(10),
                Background = BrushHex("#151E2E"),
                BorderBrush = BrushHex("#2B3D5B"),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(16, 11, 16, 11),
                Margin = new Thickness(0, 0, 0, 12),
                Visibility = Visibility.Collapsed
            };
            var progGrid = new Grid();
            progGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            progGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            var progLeft = new StackPanel();
            _statusTitle = new TextBlock
            {
                Text = "Pré-inicializando shaders...",
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 13,
                Foreground = Brushes.White
            };
            _statusSub = new TextBlock
            {
                Text = "Preparando cache de tradução RDNA2 -> Direct3D 12...",
                FontFamily = new FontFamily("Segoe UI"),
                FontSize = 11.5,
                Foreground = BrushHex("#94A3B8"),
                Margin = new Thickness(0, 2, 0, 7),
                TextTrimming = TextTrimming.CharacterEllipsis
            };
            _progressBar = new ProgressBar
            {
                Height = 7,
                Minimum = 0,
                Maximum = 100,
                Value = 0,
                Foreground = BrushHex("#38BDF8"),
                Background = BrushHex("#0B111D"),
                BorderThickness = new Thickness(0)
            };
            progLeft.Children.Add(_statusTitle);
            progLeft.Children.Add(_statusSub);
            progLeft.Children.Add(_progressBar);
            Grid.SetColumn(progLeft, 0);
            progGrid.Children.Add(progLeft);

            _cancelTaskBtn = new Button
            {
                Width = 96,
                Height = 34,
                Margin = new Thickness(14, 0, 0, 0),
                VerticalAlignment = VerticalAlignment.Center,
                Cursor = Cursors.Hand,
                Content = new TextBlock
                {
                    Text = "CANCELAR",
                    FontFamily = new FontFamily("Segoe UI Semibold"),
                    FontSize = 11,
                    Foreground = BrushHex("#FCA5A5")
                }
            };
            _cancelTaskBtn.Template = MakeRoundedButtonTemplate(6, "#3B1820", "#54222D", "#2B1117");
            _cancelTaskBtn.Click += (s, e) => CancelActiveTask();
            Grid.SetColumn(_cancelTaskBtn, 1);
            progGrid.Children.Add(_cancelTaskBtn);
            _progressDrawer.Child = progGrid;
            contentStack.Children.Add(_progressDrawer);

            // GitHub Auto-Update Banner (hidden until newer release found)
            _updateBanner = new Border
            {
                CornerRadius = new CornerRadius(10),
                Background = BrushHex("#102438"),
                BorderBrush = BrushHex("#2563EB"),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(14, 9, 14, 9),
                Margin = new Thickness(0, 0, 0, 10),
                Visibility = Visibility.Collapsed
            };
            var updGrid = new Grid();
            updGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            updGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            var updLeft = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
            _updateBannerTitle = new TextBlock
            {
                Text = "Nova versão disponível no GitHub!",
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 12.5,
                Foreground = Brushes.White
            };
            _updateBannerSub = new TextBlock
            {
                Text = "Baixa e atualiza automaticamente preservando seus saves e configurações.",
                FontFamily = new FontFamily("Segoe UI"),
                FontSize = 11,
                Foreground = BrushHex("#93C5FD"),
                TextTrimming = TextTrimming.CharacterEllipsis
            };
            updLeft.Children.Add(_updateBannerTitle);
            updLeft.Children.Add(_updateBannerSub);
            Grid.SetColumn(updLeft, 0);
            updGrid.Children.Add(updLeft);

            _updateNowBtn = new Button
            {
                Height = 32,
                Padding = new Thickness(14, 0, 14, 0),
                Margin = new Thickness(12, 0, 0, 0),
                Cursor = Cursors.Hand,
                Content = new TextBlock { Text = "⬇  ATUALIZAR AGORA", Foreground = Brushes.White, FontWeight = FontWeights.Bold, FontSize = 11.5 }
            };
            _updateNowBtn.Template = MakeRoundedButtonTemplate(6, "#2563EB", "#3B82F6", "#1D4ED8");
            _updateNowBtn.Click += async (s, e) => await ApplyUpdateAsync();
            Grid.SetColumn(_updateNowBtn, 1);
            updGrid.Children.Add(_updateNowBtn);
            _updateBanner.Child = updGrid;
            contentStack.Children.Add(_updateBanner);

            // PC Hardware Analyzer & Smart Recommendation Strip
            var hwRecBar = new Border
            {
                CornerRadius = new CornerRadius(10),
                Background = BrushHex("#131C2B"),
                BorderBrush = BrushHex("#283A57"),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(14, 9, 14, 9),
                Margin = new Thickness(0, 0, 0, 10)
            };
            var hwRecGrid = new Grid();
            hwRecGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            hwRecGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            var hwRecLeft = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
            _hwRecTitleText = new TextBlock
            {
                Text = "✨  ANÁLISE DO SEU PC: analisando VRAM, RAM e GPU...",
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 12,
                Foreground = BrushHex("#38BDF8")
            };
            _hwRecSubText = new TextBlock
            {
                Text = "Calculando a configuração recomendada (também disponível em Custom / F1 in-game).",
                FontFamily = new FontFamily("Segoe UI"),
                FontSize = 11,
                Foreground = BrushHex("#9FB0C8"),
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(0, 2, 0, 0)
            };
            hwRecLeft.Children.Add(_hwRecTitleText);
            hwRecLeft.Children.Add(_hwRecSubText);
            Grid.SetColumn(hwRecLeft, 0);
            hwRecGrid.Children.Add(hwRecLeft);

            _hwApplyRecBtn = new Button
            {
                Height = 32,
                Padding = new Thickness(13, 0, 13, 0),
                Margin = new Thickness(12, 0, 0, 0),
                VerticalAlignment = VerticalAlignment.Center,
                Cursor = Cursors.Hand,
                Content = new TextBlock { Text = "✨  APLICAR RECOMENDADO", Foreground = Brushes.White, FontWeight = FontWeights.SemiBold, FontSize = 11 }
            };
            _hwApplyRecBtn.Template = MakeRoundedButtonTemplate(6, "#0EA5E9", "#38BDF8", "#0284C7");
            _hwApplyRecBtn.Click += (s, e) => ApplyRecommendedForThisPc(true);
            Grid.SetColumn(_hwApplyRecBtn, 1);
            hwRecGrid.Children.Add(_hwApplyRecBtn);
            hwRecBar.Child = hwRecGrid;
            contentStack.Children.Add(hwRecBar);

            // Windows Virtual Memory (Pagefile) Advisor Banner (shown when Pagefile < 16 GB or Commit < 48 GB)
            _pagefileBanner = new Border
            {
                Visibility = Visibility.Collapsed,
                CornerRadius = new CornerRadius(10),
                Background = BrushHex("#2A1B0E"),
                BorderBrush = BrushHex("#D97706"),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(14, 9, 14, 9),
                Margin = new Thickness(0, 0, 0, 10)
            };
            var pfGrid = new Grid();
            pfGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            pfGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            var pfLeft = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
            _pagefileBannerTitle = new TextBlock
            {
                Text = LocaleHelper.T(
                    "⚠  MEMÓRIA VIRTUAL (PAGEFILE) BAIXA — PODE CAUSAR TRAVADINHAS E ERROS 0x8007000E",
                    "⚠  LOW WINDOWS PAGEFILE — MAY CAUSE STUTTERS AND 0x8007000E ERRORS",
                    "⚠  MEMORIA VIRTUAL (PAGEFILE) BAJA — PUEDE CAUSAR TIRONES Y ERRORES 0x8007000E"),
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 11.5,
                Foreground = BrushHex("#FBBF24")
            };
            _pagefileBannerSub = new TextBlock
            {
                Text = LocaleHelper.T(
                    "Recomendado: 16–32 GB de Pagefile (Inicial 16384 MB / Máx 32768 MB) para evitar picos de Commit na cidade.",
                    "Recommended: 16–32 GB Pagefile (Initial 16384 MB / Max 32768 MB) to prevent city commit spikes.",
                    "Recomendado: 16–32 GB de Pagefile (Inicial 16384 MB / Máx 32768 MB) para evitar picos de Commit."),
                FontFamily = new FontFamily("Segoe UI"),
                FontSize = 10.5,
                Foreground = BrushHex("#FDE68A"),
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(0, 2, 0, 0)
            };
            pfLeft.Children.Add(_pagefileBannerTitle);
            pfLeft.Children.Add(_pagefileBannerSub);
            Grid.SetColumn(pfLeft, 0);
            pfGrid.Children.Add(pfLeft);

            _pagefileOpenBtn = new Button
            {
                Height = 32,
                Padding = new Thickness(12, 0, 12, 0),
                Margin = new Thickness(12, 0, 0, 0),
                VerticalAlignment = VerticalAlignment.Center,
                Cursor = Cursors.Hand,
                ToolTip = LocaleHelper.T(
                    "Abre Opções de Desempenho do Windows → aba Avançado → Memória Virtual → Alterar → 16384 a 32768 MB → Definir → OK",
                    "Opens Windows Performance Options → Advanced tab → Virtual Memory → Change → 16384 to 32768 MB → Set → OK",
                    "Abre Opciones de Rendimiento de Windows → pestaña Opciones avanzadas → Memoria virtual → Cambiar → 16384 a 32768 MB"),
                Content = new TextBlock
                {
                    Text = LocaleHelper.T("⚙  ABRIR MEMÓRIA VIRTUAL", "⚙  OPEN VIRTUAL MEMORY", "⚙  ABRIR MEMORIA VIRTUAL"),
                    Foreground = Brushes.White,
                    FontWeight = FontWeights.SemiBold,
                    FontSize = 11
                }
            };
            _pagefileOpenBtn.Template = MakeRoundedButtonTemplate(6, "#D97706", "#F59E0B", "#B45309");
            _pagefileOpenBtn.Click += (s, e) => OpenWindowsVirtualMemorySettings();
            Grid.SetColumn(_pagefileOpenBtn, 1);
            pfGrid.Children.Add(_pagefileOpenBtn);
            _pagefileBanner.Child = pfGrid;
            contentStack.Children.Add(_pagefileBanner);

            // Controller & HUD Layout Strip (Auto or Manual)
            var inputBar = new Border
            {
                CornerRadius = new CornerRadius(10),
                Background = BrushHex("#131A26"),
                BorderBrush = BrushHex("#222D40"),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(14, 9, 14, 9),
                Margin = new Thickness(0, 0, 0, 12)
            };
            var inputGrid = new Grid();
            inputGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1.05, GridUnitType.Star) });
            inputGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1.05, GridUnitType.Star) });
            inputGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1.10, GridUnitType.Star) });
            inputGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(0.95, GridUnitType.Star) });

            var ctrlCol = new StackPanel { Margin = new Thickness(0, 0, 10, 0) };
            ctrlCol.Children.Add(new TextBlock
            {
                Text = LocaleHelper.T("🎮  CONTROLE / INPUT", "🎮  CONTROLLER / INPUT", "🎮  CONTROL / INPUT"),
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 9.5,
                Foreground = BrushHex("#7E90AA"),
                Margin = new Thickness(2, 0, 0, 3)
            });
            _controlsBox = new ComboBox
            {
                Height = 30,
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 11.5,
                VerticalContentAlignment = VerticalAlignment.Center
            };
            foreach (var c in ControllerDetector.ControlsChoices) _controlsBox.Items.Add(c.Label);
            _controlsBox.SelectedIndex = ControllerDetector.IndexOf(ControllerDetector.ControlsChoices, _cfg.ControlsMode);
            _controlsBox.SelectionChanged += (s, e) =>
            {
                if (_syncingUi || _controlsBox.SelectedIndex < 0) return;
                _cfg.ControlsMode = ControllerDetector.ControlsChoices[_controlsBox.SelectedIndex].Value;
                _cfg.Save();
                UpdateVictorySettingKeys();
                UpdateActiveProfileBanner();
            };
            ctrlCol.Children.Add(_controlsBox);
            Grid.SetColumn(ctrlCol, 0);
            inputGrid.Children.Add(ctrlCol);

            var promptCol = new StackPanel { Margin = new Thickness(0, 0, 10, 0) };
            promptCol.Children.Add(new TextBlock
            {
                Text = LocaleHelper.T("🖼  LAYOUT DE BOTÕES (HUD)", "🖼  BUTTON PROMPTS (HUD)", "🖼  BOTONES EN PANTALLA"),
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 9.5,
                Foreground = BrushHex("#7E90AA"),
                Margin = new Thickness(2, 0, 0, 3)
            });
            _promptsBox = new ComboBox
            {
                Height = 30,
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 11.5,
                VerticalContentAlignment = VerticalAlignment.Center
            };
            foreach (var p in ControllerDetector.PromptsChoices) _promptsBox.Items.Add(p.Label);
            _promptsBox.SelectedIndex = ControllerDetector.IndexOf(ControllerDetector.PromptsChoices, _cfg.PromptsLayout);
            _promptsBox.SelectionChanged += (s, e) =>
            {
                if (_syncingUi || _promptsBox.SelectedIndex < 0) return;
                _cfg.PromptsLayout = ControllerDetector.PromptsChoices[_promptsBox.SelectedIndex].Value;
                _cfg.Save();
                UpdateVictorySettingKeys();
                UpdateActiveProfileBanner();
            };
            promptCol.Children.Add(_promptsBox);
            Grid.SetColumn(promptCol, 1);
            inputGrid.Children.Add(promptCol);

            _gameLocaleChoices = LocaleHelper.GameLocaleChoices();
            _uiLangChoices = LocaleHelper.UiLangChoices();
            var langCol = new StackPanel { Margin = new Thickness(0, 0, 10, 0) };
            langCol.Children.Add(new TextBlock
            {
                Text = LocaleHelper.T("🌐  IDIOMA DO JOGO (AUTO)", "🌐  GAME LANGUAGE (AUTO)", "🌐  IDIOMA DEL JUEGO"),
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 9.5,
                Foreground = BrushHex("#7E90AA"),
                Margin = new Thickness(2, 0, 0, 3)
            });
            _gameLangBox = new ComboBox
            {
                Height = 30,
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 11.5,
                VerticalContentAlignment = VerticalAlignment.Center
            };
            foreach (var lc in _gameLocaleChoices) _gameLangBox.Items.Add(lc.Label);
            _gameLangBox.SelectedIndex = LocaleHelper.IndexOf(_gameLocaleChoices, _cfg.GameLocale);
            _gameLangBox.SelectionChanged += (s, e) =>
            {
                if (_syncingUi || _gameLangBox.SelectedIndex < 0) return;
                _cfg.GameLocale = _gameLocaleChoices[_gameLangBox.SelectedIndex].Value;
                _cfg.Save();
                UpdateVictorySettingKeys();
                UpdateActiveProfileBanner();
            };
            langCol.Children.Add(_gameLangBox);
            Grid.SetColumn(langCol, 2);
            inputGrid.Children.Add(langCol);

            var detectCol = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
            var detectTitleRow = new StackPanel { Orientation = Orientation.Horizontal, Margin = new Thickness(0, 0, 0, 3) };
            _detectedInputDot = new Ellipse
            {
                Width = 7,
                Height = 7,
                Fill = BrushHex("#34D399"),
                Margin = new Thickness(0, 0, 6, 0),
                VerticalAlignment = VerticalAlignment.Center
            };
            detectTitleRow.Children.Add(_detectedInputDot);
            detectTitleRow.Children.Add(new TextBlock
            {
                Text = LocaleHelper.T("DETECTADO AGORA", "DETECTED NOW", "DETECTADO AHORA"),
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 9.5,
                Foreground = BrushHex("#7E90AA")
            });
            detectCol.Children.Add(detectTitleRow);
            _detectedInputText = new TextBlock
            {
                Text = LocaleHelper.T("Verificando controles...", "Checking controllers...", "Comprobando controles..."),
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 12,
                Foreground = Brushes.White,
                TextTrimming = TextTrimming.CharacterEllipsis
            };
            detectCol.Children.Add(_detectedInputText);
            Grid.SetColumn(detectCol, 3);
            inputGrid.Children.Add(detectCol);

            inputBar.Child = inputGrid;
            contentStack.Children.Add(inputBar);

            var cardsGrid = new Grid();
            for (int i = 0; i < 4; i++)
                cardsGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

            cardsGrid.Children.Add(MakeStatCard(0, "PLACA DE VÍDEO", "Detectando GPU...", "#38BDF8", out _cardGpuVal));
            cardsGrid.Children.Add(MakeStatCard(1, "PROCESSADOR & RAM", "Detectando CPU...", "#A78BFA", out _cardCpuVal));

            _dlssCard = MakeStatCard(2, "NVIDIA DLSS / FG", "Verificando...", "#34D399", out _cardDlssVal);
            var dlssPanel = (StackPanel)_dlssCard.Child;
            _dlssInstallBtn = new Button
            {
                Height = 24,
                Margin = new Thickness(0, 7, 0, 0),
                HorizontalAlignment = HorizontalAlignment.Left,
                Padding = new Thickness(10, 0, 10, 0),
                Cursor = Cursors.Hand,
                Visibility = Visibility.Collapsed,
                Content = new TextBlock
                {
                    Text = "BAIXAR DLSS SDK",
                    FontFamily = new FontFamily("Segoe UI Semibold"),
                    FontSize = 10.5,
                    Foreground = Brushes.White
                }
            };
            _dlssInstallBtn.Template = MakeRoundedButtonTemplate(5, "#2563EB", "#3B82F6", "#1D4ED8");
            _dlssInstallBtn.Click += async (s, e) => await DownloadDlssAsync();
            dlssPanel.Children.Add(_dlssInstallBtn);
            cardsGrid.Children.Add(_dlssCard);

            cardsGrid.Children.Add(MakeStatCard(3, "PRÉ-INICIALIZAÇÃO", "Verificando cache...", "#F472B6", out _cardWarmVal));
            contentStack.Children.Add(cardsGrid);

            var tipsBorder = new Border
            {
                CornerRadius = new CornerRadius(10),
                Background = BrushHex("#111722"),
                BorderBrush = BrushHex("#1E283A"),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(16, 11, 16, 11),
                Margin = new Thickness(0, 12, 0, 0)
            };
            var tipsGrid = new Grid();
            tipsGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            tipsGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            var tipsText = new TextBlock
            {
                Text = "Dica: Pressione [F1] no jogo para abrir o Menu Live Control (troca de controle ao vivo, perfil atual, presets e [T] Trim VRAM) e [F3] para telemetria + Top GPU Pass. O layout de botões na tela (PS/Xbox/Nintendo/Teclado/Genérico) muda ao iniciar ou ao reiniciar pelo [R] no F1.",
                FontFamily = new FontFamily("Segoe UI"),
                FontSize = 11.5,
                Foreground = BrushHex("#8EA0BA"),
                TextWrapping = TextWrapping.Wrap,
                VerticalAlignment = VerticalAlignment.Center
            };
            Grid.SetColumn(tipsText, 0);
            tipsGrid.Children.Add(tipsText);

            var wizardReopenBtn = new Button
            {
                Height = 30,
                Padding = new Thickness(12, 0, 12, 0),
                Margin = new Thickness(14, 0, 0, 0),
                Cursor = Cursors.Hand,
                Content = new TextBlock
                {
                    Text = "ASSISTENTE DE SETUP",
                    FontFamily = new FontFamily("Segoe UI Semibold"),
                    FontSize = 11,
                    Foreground = BrushHex("#93C5FD")
                }
            };
            wizardReopenBtn.Template = MakeRoundedButtonTemplate(6, "#17253B", "#1E3252", "#111C2E");
            wizardReopenBtn.Click += (s, e) => OpenWizard(0);
            Grid.SetColumn(wizardReopenBtn, 1);
            tipsGrid.Children.Add(wizardReopenBtn);

            tipsBorder.Child = tipsGrid;
            contentStack.Children.Add(tipsBorder);
            mainLayout.Children.Add(contentStack);

            // ---------------- ROW 3: FOOTER ----------------
            var footer = new Border
            {
                Background = BrushHex("#0A0E14"),
                BorderBrush = BrushHex("#1B2230"),
                BorderThickness = new Thickness(0, 1, 0, 0),
                Padding = new Thickness(28, 0, 28, 0)
            };
            Grid.SetRow(footer, 3);
            var footDock = new DockPanel();
            footDock.Children.Add(new TextBlock
            {
                Text = "GTA6-XUMA v" + AppMeta.Version + "  ·  Engine VIctory-XUMA 29.03 + XUMA Stage 8 SDK (MIT)",
                FontFamily = new FontFamily("Segoe UI"),
                FontSize = 11,
                Foreground = BrushHex("#64748B"),
                VerticalAlignment = VerticalAlignment.Center
            });
            var footRight = new TextBlock
            {
                Text = "Sem aviso de reinício 20s  ·  Título limpo: GTA6-XUMA",
                FontFamily = new FontFamily("Segoe UI"),
                FontSize = 11,
                Foreground = BrushHex("#475569"),
                VerticalAlignment = VerticalAlignment.Center,
                HorizontalAlignment = HorizontalAlignment.Right
            };
            DockPanel.SetDock(footRight, Dock.Right);
            footDock.Children.Add(footRight);
            footer.Child = footDock;
            mainLayout.Children.Add(footer);

            // ---------------- OVERLAYS ----------------
            _wizardOverlay = BuildWizardOverlay();
            rootGrid.Children.Add(_wizardOverlay);

            _settingsOverlay = BuildSettingsOverlay();
            rootGrid.Children.Add(_settingsOverlay);

            _savesOverlay = BuildSavesOverlay();
            rootGrid.Children.Add(_savesOverlay);

            _reportOverlay = BuildReportOverlay();
            rootGrid.Children.Add(_reportOverlay);

            Content = outer;
        }

        private Grid BuildWizardOverlay()
        {
            var overlay = new Grid
            {
                Background = BrushHex("#CC06090F"),
                Visibility = Visibility.Collapsed
            };

            var modal = new Border
            {
                Width = 650,
                VerticalAlignment = VerticalAlignment.Center,
                HorizontalAlignment = HorizontalAlignment.Center,
                CornerRadius = new CornerRadius(14),
                Background = BrushHex("#131A26"),
                BorderBrush = BrushHex("#2D3B54"),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(28, 24, 28, 24),
                Effect = new DropShadowEffect { BlurRadius = 32, ShadowDepth = 8, Opacity = 0.85, Color = Colors.Black }
            };

            var stack = new StackPanel();
            _wizStepBadge = new TextBlock { FontFamily = new FontFamily("Segoe UI Semibold"), FontSize = 11, Foreground = BrushHex("#38BDF8") };
            _wizTitle = new TextBlock { FontFamily = new FontFamily("Segoe UI"), FontWeight = FontWeights.Bold, FontSize = 22, Foreground = Brushes.White, Margin = new Thickness(0, 6, 0, 6) };
            _wizDesc = new TextBlock { FontFamily = new FontFamily("Segoe UI"), FontSize = 13, Foreground = BrushHex("#94A3B8"), TextWrapping = TextWrapping.Wrap, Margin = new Thickness(0, 0, 0, 18) };
            stack.Children.Add(_wizStepBadge);
            stack.Children.Add(_wizTitle);
            stack.Children.Add(_wizDesc);

            // Step 1: Game Path
            _wizStep1Panel = new StackPanel();
            var pathRow = new Grid();
            pathRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            pathRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            pathRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            _wizPathBox = new TextBox
            {
                Height = 38,
                Background = BrushHex("#0B1018"),
                Foreground = Brushes.White,
                BorderBrush = BrushHex("#2D3B54"),
                Padding = new Thickness(10, 8, 10, 8),
                FontFamily = new FontFamily("Segoe UI"),
                FontSize = 12.5
            };
            Grid.SetColumn(_wizPathBox, 0);
            pathRow.Children.Add(_wizPathBox);

            var browseBtn = new Button
            {
                Height = 38,
                Padding = new Thickness(14, 0, 14, 0),
                Margin = new Thickness(8, 0, 0, 0),
                Cursor = Cursors.Hand,
                Content = new TextBlock { Text = "PROCURAR...", Foreground = Brushes.White, FontWeight = FontWeights.SemiBold, FontSize = 12 }
            };
            browseBtn.Template = MakeRoundedButtonTemplate(6, "#2563EB", "#3B82F6", "#1D4ED8");
            browseBtn.Click += (s, e) =>
            {
                string picked = BrowseForGameExe();
                if (!string.IsNullOrEmpty(picked))
                {
                    _wizPathBox.Text = picked;
                    _cfg.GameExePath = picked;
                    LoadHeroSplash();
                    UpdateWizardHint();
                }
            };
            Grid.SetColumn(browseBtn, 1);
            pathRow.Children.Add(browseBtn);

            var scanBtn = new Button
            {
                Height = 38,
                Padding = new Thickness(12, 0, 12, 0),
                Margin = new Thickness(8, 0, 0, 0),
                Cursor = Cursors.Hand,
                Content = new TextBlock { Text = "AUTO", Foreground = BrushHex("#E2E8F0"), FontWeight = FontWeights.SemiBold, FontSize = 12 }
            };
            scanBtn.Template = MakeRoundedButtonTemplate(6, "#1E293B", "#2C3B54", "#151D2B");
            scanBtn.Click += async (s, e) =>
            {
                _wizDetectHint.Text = "Escaneando discos locais em busca de game_scarlett_master.exe...";
                string found = await Task.Run(() => AutoDetectGameExe());
                if (!string.IsNullOrEmpty(found))
                {
                    _wizPathBox.Text = found;
                    _cfg.GameExePath = found;
                    LoadHeroSplash();
                }
                UpdateWizardHint();
            };
            Grid.SetColumn(scanBtn, 2);
            pathRow.Children.Add(scanBtn);

            _wizStep1Panel.Children.Add(pathRow);
            _wizDetectHint = new TextBlock { FontFamily = new FontFamily("Segoe UI"), FontSize = 12, Foreground = BrushHex("#34D399"), Margin = new Thickness(2, 10, 0, 0), TextWrapping = TextWrapping.Wrap };
            _wizStep1Panel.Children.Add(_wizDetectHint);
            stack.Children.Add(_wizStep1Panel);

            // Step 2: Gamertag + Preset + DLSS
            _wizStep2Panel = new StackPanel { Visibility = Visibility.Collapsed };
            _wizStep2Panel.Children.Add(new TextBlock
            {
                Text = "Nome do Jogador na Seleção de Conta (Gamertag):",
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 12.5,
                Foreground = BrushHex("#CBD5E1"),
                Margin = new Thickness(0, 0, 0, 5)
            });
            _wizPlayerBox = new TextBox
            {
                Height = 36,
                MaxLength = 15,
                Background = BrushHex("#0B1018"),
                Foreground = Brushes.White,
                BorderBrush = BrushHex("#2D3B54"),
                Padding = new Thickness(10, 7, 10, 7),
                FontSize = 13,
                Margin = new Thickness(0, 0, 0, 12)
            };
            _wizStep2Panel.Children.Add(_wizPlayerBox);

            _wizHwRecText = new TextBlock
            {
                Text = "✨ Analisando seu computador para recomendar o melhor perfil...",
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 11.5,
                Foreground = BrushHex("#38BDF8"),
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(0, 0, 0, 8)
            };
            _wizStep2Panel.Children.Add(_wizHwRecText);

            _wizStep2Panel.Children.Add(new TextBlock
            {
                Text = "Perfil Gráfico (Recomendado pelo seu PC ou Custom):",
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 12.5,
                Foreground = BrushHex("#CBD5E1"),
                Margin = new Thickness(0, 0, 0, 5)
            });
            _wizPresetBox = new ComboBox { Height = 34, FontSize = 12.5, Margin = new Thickness(0, 0, 0, 10) };
            foreach (var p in PresetSpec.All) _wizPresetBox.Items.Add(p.Title + "  —  " + p.Badge);
            _wizPresetBox.SelectedIndex = 1;
            _wizStep2Panel.Children.Add(_wizPresetBox);

            var wizInputGrid = new Grid { Margin = new Thickness(0, 0, 0, 12) };
            wizInputGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            wizInputGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

            var wizCtrlCol = new StackPanel { Margin = new Thickness(0, 0, 6, 0) };
            wizCtrlCol.Children.Add(new TextBlock
            {
                Text = "Controle / Input:",
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 12,
                Foreground = BrushHex("#CBD5E1"),
                Margin = new Thickness(0, 0, 0, 4)
            });
            _wizControlsBox = new ComboBox { Height = 34, FontSize = 12 };
            foreach (var c in ControllerDetector.ControlsChoices) _wizControlsBox.Items.Add(c.Label);
            _wizControlsBox.SelectedIndex = 0;
            wizCtrlCol.Children.Add(_wizControlsBox);
            Grid.SetColumn(wizCtrlCol, 0);
            wizInputGrid.Children.Add(wizCtrlCol);

            var wizPromptCol = new StackPanel { Margin = new Thickness(6, 0, 0, 0) };
            wizPromptCol.Children.Add(new TextBlock
            {
                Text = "Layout na Tela (HUD):",
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 12,
                Foreground = BrushHex("#CBD5E1"),
                Margin = new Thickness(0, 0, 0, 4)
            });
            _wizPromptsBox = new ComboBox { Height = 34, FontSize = 12 };
            foreach (var p in ControllerDetector.PromptsChoices) _wizPromptsBox.Items.Add(p.Label);
            _wizPromptsBox.SelectedIndex = 0;
            wizPromptCol.Children.Add(_wizPromptsBox);
            Grid.SetColumn(wizPromptCol, 1);
            wizInputGrid.Children.Add(wizPromptCol);
            _wizStep2Panel.Children.Add(wizInputGrid);

            var dlssBox = new Border
            {
                CornerRadius = new CornerRadius(8),
                Background = BrushHex("#0E1522"),
                BorderBrush = BrushHex("#24324A"),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(14, 11, 14, 11)
            };
            var dlssRow = new DockPanel();
            _wizDlssStatus = new TextBlock { FontFamily = new FontFamily("Segoe UI"), FontSize = 12, Foreground = BrushHex("#CBD5E1"), VerticalAlignment = VerticalAlignment.Center, TextWrapping = TextWrapping.Wrap };
            _wizDlssBtn = new Button
            {
                Height = 32,
                Padding = new Thickness(14, 0, 14, 0),
                Margin = new Thickness(12, 0, 0, 0),
                Cursor = Cursors.Hand,
                Content = new TextBlock { Text = "BAIXAR DLSS", Foreground = Brushes.White, FontWeight = FontWeights.SemiBold, FontSize = 11.5 }
            };
            _wizDlssBtn.Template = MakeRoundedButtonTemplate(6, "#2563EB", "#3B82F6", "#1D4ED8");
            _wizDlssBtn.Click += async (s, e) =>
            {
                _wizDlssBtn.IsEnabled = false;
                await DownloadDlssAsync();
                RefreshReadinessCards();
                UpdateWizardDlssUi();
            };
            DockPanel.SetDock(_wizDlssBtn, Dock.Right);
            dlssRow.Children.Add(_wizDlssBtn);
            dlssRow.Children.Add(_wizDlssStatus);
            dlssBox.Child = dlssRow;
            _wizStep2Panel.Children.Add(dlssBox);
            stack.Children.Add(_wizStep2Panel);

            // Step 3: Warm-Up Fast vs Full
            _wizStep3Panel = new StackPanel { Visibility = Visibility.Collapsed };
            var warmCard = new Border
            {
                CornerRadius = new CornerRadius(8),
                Background = BrushHex("#0E1522"),
                BorderBrush = BrushHex("#24324A"),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(16, 14, 16, 14)
            };
            var warmInner = new StackPanel();
            warmInner.Children.Add(new TextBlock
            {
                Text = "Pré-Inicialização de Shaders (Sem aviso de reinício de 20s)",
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 13,
                Foreground = Brushes.White
            });
            warmInner.Children.Add(new TextBlock
            {
                Text = "• Warm-Up Rápido (~1–2 min): pré-aquece shaders iniciais · precisa de ~2 GB livres em disco.\n• Warm-Up Completo (retomável): compila todos os ~88k pipelines · precisa de ~10 GB livres em disco (inclui cache DX12 do driver).",
                FontFamily = new FontFamily("Segoe UI"),
                FontSize = 12,
                Foreground = BrushHex("#94A3B8"),
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(0, 6, 0, 8)
            });
            _wizDiskInfoText = new TextBlock
            {
                Text = "Verificando espaço livre no disco do cache...",
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 11.5,
                Foreground = BrushHex("#34D399"),
                Margin = new Thickness(0, 0, 0, 12)
            };
            warmInner.Children.Add(_wizDiskInfoText);
            var warmBtns = new StackPanel { Orientation = Orientation.Horizontal };
            var fastWarmBtn = new Button
            {
                Height = 38,
                Padding = new Thickness(14, 0, 14, 0),
                Cursor = Cursors.Hand,
                Content = new TextBlock { Text = "⚡  WARM-UP RÁPIDO (~2 GB)", Foreground = Brushes.White, FontWeight = FontWeights.Bold, FontSize = 12 }
            };
            fastWarmBtn.Template = MakeRoundedButtonTemplate(7, "#0EA5E9", "#38BDF8", "#0284C7");
            fastWarmBtn.Click += async (s, e) =>
            {
                FinishWizard();
                await RunWarmupAsync(false, false);
            };
            warmBtns.Children.Add(fastWarmBtn);

            var fullWarmBtn = new Button
            {
                Height = 38,
                Padding = new Thickness(14, 0, 14, 0),
                Margin = new Thickness(10, 0, 0, 0),
                Cursor = Cursors.Hand,
                Content = new TextBlock { Text = "WARM-UP COMPLETO (~10 GB)", Foreground = BrushHex("#E2E8F0"), FontWeight = FontWeights.SemiBold, FontSize = 12 }
            };
            fullWarmBtn.Template = MakeRoundedButtonTemplate(7, "#1E293B", "#2D3E58", "#151E2C");
            fullWarmBtn.Click += async (s, e) =>
            {
                FinishWizard();
                await RunWarmupAsync(true, false);
            };
            warmBtns.Children.Add(fullWarmBtn);
            warmInner.Children.Add(warmBtns);
            warmCard.Child = warmInner;
            _wizStep3Panel.Children.Add(warmCard);
            stack.Children.Add(_wizStep3Panel);

            var navRow = new DockPanel { Margin = new Thickness(0, 22, 0, 0) };
            _wizBackBtn = new Button
            {
                Width = 110,
                Height = 38,
                Cursor = Cursors.Hand,
                Content = new TextBlock { Text = "VOLTAR", Foreground = BrushHex("#CBD5E1"), FontWeight = FontWeights.SemiBold, FontSize = 12 }
            };
            _wizBackBtn.Template = MakeRoundedButtonTemplate(7, "#1E293B", "#2D3C54", "#151E2C");
            _wizBackBtn.Click += (s, e) => { if (_wizardStep > 0) SetWizardStep(_wizardStep - 1); };
            DockPanel.SetDock(_wizBackBtn, Dock.Left);
            navRow.Children.Add(_wizBackBtn);

            _wizNextBtn = new Button
            {
                Width = 175,
                Height = 38,
                HorizontalAlignment = HorizontalAlignment.Right,
                Cursor = Cursors.Hand,
                Content = new TextBlock { Text = "CONTINUAR  →", Foreground = Brushes.White, FontWeight = FontWeights.Bold, FontSize = 12.5 }
            };
            _wizNextBtn.Template = MakeRoundedButtonTemplate(7, "#22C55E", "#2AD668", "#16A34A");
            _wizNextBtn.Click += (s, e) => WizardNext();
            DockPanel.SetDock(_wizNextBtn, Dock.Right);
            navRow.Children.Add(_wizNextBtn);
            stack.Children.Add(navRow);

            modal.Child = stack;
            overlay.Children.Add(modal);
            return overlay;
        }

        private Grid BuildSettingsOverlay()
        {
            var overlay = new Grid { Background = BrushHex("#CC06090F"), Visibility = Visibility.Collapsed };
            var modal = new Border
            {
                Width = 600,
                VerticalAlignment = VerticalAlignment.Center,
                HorizontalAlignment = HorizontalAlignment.Center,
                CornerRadius = new CornerRadius(14),
                Background = BrushHex("#131A26"),
                BorderBrush = BrushHex("#2D3B54"),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(26, 22, 26, 22)
            };
            var stack = new StackPanel();
            stack.Children.Add(new TextBlock
            {
                Text = "Configurações do GTA6-XUMA",
                FontFamily = new FontFamily("Segoe UI"),
                FontWeight = FontWeights.Bold,
                FontSize = 20,
                Foreground = Brushes.White,
                Margin = new Thickness(0, 0, 0, 14)
            });

            // Gamertag input
            stack.Children.Add(new TextBlock
            {
                Text = "Nome do Jogador na Seleção de Conta (Gamertag — máx. 15 caracteres):",
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 12,
                Foreground = BrushHex("#94A3B8"),
                Margin = new Thickness(0, 0, 0, 5)
            });
            _setPlayerBox = new TextBox
            {
                Height = 36,
                MaxLength = 15,
                Background = BrushHex("#0B1018"),
                Foreground = Brushes.White,
                BorderBrush = BrushHex("#2D3B54"),
                Padding = new Thickness(10, 7, 10, 7),
                FontSize = 13,
                Margin = new Thickness(0, 0, 0, 14)
            };
            stack.Children.Add(_setPlayerBox);

            // Game exe path
            stack.Children.Add(new TextBlock
            {
                Text = "Caminho de game_scarlett_master.exe:",
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 12,
                Foreground = BrushHex("#94A3B8"),
                Margin = new Thickness(0, 0, 0, 5)
            });
            var row = new Grid { Margin = new Thickness(0, 0, 0, 14) };
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            _setPathBox = new TextBox
            {
                Height = 36,
                Background = BrushHex("#0B1018"),
                Foreground = Brushes.White,
                BorderBrush = BrushHex("#2D3B54"),
                Padding = new Thickness(10, 7, 10, 7),
                FontSize = 12
            };
            Grid.SetColumn(_setPathBox, 0);
            row.Children.Add(_setPathBox);

            var pick = new Button
            {
                Height = 36,
                Padding = new Thickness(14, 0, 14, 0),
                Margin = new Thickness(8, 0, 0, 0),
                Cursor = Cursors.Hand,
                Content = new TextBlock { Text = "ALTERAR", Foreground = Brushes.White, FontWeight = FontWeights.SemiBold, FontSize = 11.5 }
            };
            pick.Template = MakeRoundedButtonTemplate(6, "#2563EB", "#3B82F6", "#1D4ED8");
            pick.Click += (s, e) =>
            {
                string p = BrowseForGameExe();
                if (!string.IsNullOrEmpty(p)) _setPathBox.Text = p;
            };
            Grid.SetColumn(pick, 1);
            row.Children.Add(pick);
            stack.Children.Add(row);

            // Controller & HUD Layout in Settings modal
            var setInputGrid = new Grid { Margin = new Thickness(0, 0, 0, 6) };
            setInputGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            setInputGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

            var setCtrlCol = new StackPanel { Margin = new Thickness(0, 0, 6, 0) };
            setCtrlCol.Children.Add(new TextBlock
            {
                Text = "Controle / Input (Auto ou Manual):",
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 12,
                Foreground = BrushHex("#94A3B8"),
                Margin = new Thickness(0, 0, 0, 4)
            });
            _setControlsBox = new ComboBox { Height = 34, FontSize = 12 };
            foreach (var c in ControllerDetector.ControlsChoices) _setControlsBox.Items.Add(c.Label);
            setCtrlCol.Children.Add(_setControlsBox);
            Grid.SetColumn(setCtrlCol, 0);
            setInputGrid.Children.Add(setCtrlCol);

            var setPromptCol = new StackPanel { Margin = new Thickness(6, 0, 0, 0) };
            setPromptCol.Children.Add(new TextBlock
            {
                Text = "Layout de Botões na Tela (HUD):",
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 12,
                Foreground = BrushHex("#94A3B8"),
                Margin = new Thickness(0, 0, 0, 4)
            });
            _setPromptsBox = new ComboBox { Height = 34, FontSize = 12 };
            foreach (var p in ControllerDetector.PromptsChoices) _setPromptsBox.Items.Add(p.Label);
            setPromptCol.Children.Add(_setPromptsBox);
            Grid.SetColumn(setPromptCol, 1);
            setInputGrid.Children.Add(setPromptCol);
            stack.Children.Add(setInputGrid);

            _setDetectedHint = new TextBlock
            {
                Text = "Detectado agora: Teclado + Mouse",
                FontFamily = new FontFamily("Segoe UI"),
                FontSize = 11.5,
                Foreground = BrushHex("#34D399"),
                Margin = new Thickness(0, 0, 0, 10)
            };
            stack.Children.Add(_setDetectedHint);

            // Game & Launcher Language in Settings modal
            var setLangGrid = new Grid { Margin = new Thickness(0, 0, 0, 10) };
            setLangGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            setLangGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

            var setGameLangCol = new StackPanel { Margin = new Thickness(0, 0, 6, 0) };
            setGameLangCol.Children.Add(new TextBlock
            {
                Text = LocaleHelper.T("Idioma do Jogo (Áudio/Textos/Menus):", "Game Language (Audio/Subtitles/Menus):", "Idioma del Juego (Audio/Textos/Menús):"),
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 12,
                Foreground = BrushHex("#94A3B8"),
                Margin = new Thickness(0, 0, 0, 4)
            });
            _setGameLangBox = new ComboBox { Height = 34, FontSize = 12 };
            foreach (var lc in _gameLocaleChoices) _setGameLangBox.Items.Add(lc.Label);
            setGameLangCol.Children.Add(_setGameLangBox);
            Grid.SetColumn(setGameLangCol, 0);
            setLangGrid.Children.Add(setGameLangCol);

            var setUiLangCol = new StackPanel { Margin = new Thickness(6, 0, 0, 0) };
            setUiLangCol.Children.Add(new TextBlock
            {
                Text = LocaleHelper.T("Idioma do Launcher (Reinicia ao salvar):", "Launcher Language (Reopen to apply):", "Idioma del Launcher (Reabrir para aplicar):"),
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 12,
                Foreground = BrushHex("#94A3B8"),
                Margin = new Thickness(0, 0, 0, 4)
            });
            _setUiLangBox = new ComboBox { Height = 34, FontSize = 12 };
            foreach (var uc in _uiLangChoices) _setUiLangBox.Items.Add(uc.Label);
            setUiLangCol.Children.Add(_setUiLangBox);
            Grid.SetColumn(setUiLangCol, 1);
            setLangGrid.Children.Add(setUiLangCol);
            stack.Children.Add(setLangGrid);

            // GitHub Auto-Update Repo
            stack.Children.Add(new TextBlock
            {
                Text = "Atualização Automática (Repositório GitHub — formato usuario/repositorio):",
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 12,
                Foreground = BrushHex("#94A3B8"),
                Margin = new Thickness(0, 0, 0, 4)
            });
            var repoRow = new Grid { Margin = new Thickness(0, 0, 0, 4) };
            repoRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            repoRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            _setRepoBox = new TextBox
            {
                Height = 34,
                Background = BrushHex("#0B1018"),
                Foreground = Brushes.White,
                BorderBrush = BrushHex("#2D3B54"),
                Padding = new Thickness(10, 6, 10, 6),
                FontSize = 12
            };
            Grid.SetColumn(_setRepoBox, 0);
            repoRow.Children.Add(_setRepoBox);

            var checkUpdBtn = new Button
            {
                Height = 34,
                Padding = new Thickness(12, 0, 12, 0),
                Margin = new Thickness(8, 0, 0, 0),
                Cursor = Cursors.Hand,
                Content = new TextBlock { Text = "🔄 VERIFICAR", Foreground = Brushes.White, FontWeight = FontWeights.SemiBold, FontSize = 11 }
            };
            checkUpdBtn.Template = MakeRoundedButtonTemplate(6, "#2563EB", "#3B82F6", "#1D4ED8");
            checkUpdBtn.Click += async (s, e) =>
            {
                _cfg.UpdateRepo = _setRepoBox.Text.Trim();
                _cfg.Save();
                await CheckForUpdatesAsync(true);
            };
            Grid.SetColumn(checkUpdBtn, 1);
            repoRow.Children.Add(checkUpdBtn);
            stack.Children.Add(repoRow);

            _setUpdateStatus = new TextBlock
            {
                Text = "Versão atual: v" + AppMeta.Version + " · Configure usuario/repo para atualizações automáticas via GitHub Releases.",
                FontFamily = new FontFamily("Segoe UI"),
                FontSize = 11,
                Foreground = BrushHex("#7E90AA"),
                Margin = new Thickness(0, 0, 0, 10),
                TextWrapping = TextWrapping.Wrap
            };
            stack.Children.Add(_setUpdateStatus);

            bool isDevMode = Environment.GetCommandLineArgs().Any(a => string.Equals(a, "--dev", StringComparison.OrdinalIgnoreCase));

            var xumaGrid = new Grid { Margin = new Thickness(0, 0, 0, 10) };
            xumaGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            if (isDevMode)
            {
                xumaGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(10) });
                xumaGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            }

            _setBackendBox = new ComboBox { Height = 34, FontSize = 12 };
            foreach (var lbl in XumaBackendLabels) _setBackendBox.Items.Add(lbl);
            if (isDevMode)
            {
                var backendCol = new StackPanel();
                backendCol.Children.Add(new TextBlock
                {
                    Text = "XUMA ENGINE BACKEND (DEV)",
                    FontFamily = new FontFamily("Segoe UI"),
                    FontSize = 11,
                    FontWeight = FontWeights.Bold,
                    Foreground = BrushHex("#94A3B8"),
                    Margin = new Thickness(0, 0, 0, 4)
                });
                backendCol.Children.Add(_setBackendBox);
                Grid.SetColumn(backendCol, 0);
                xumaGrid.Children.Add(backendCol);
            }

            var amcCol = new StackPanel();
            amcCol.Children.Add(new TextBlock
            {
                Text = "XUMA ADAPTIVE MEMORY (XAMC)",
                FontFamily = new FontFamily("Segoe UI"),
                FontSize = 11,
                FontWeight = FontWeights.Bold,
                Foreground = BrushHex("#94A3B8"),
                Margin = new Thickness(0, 0, 0, 4)
            });
            _setXamcBox = new ComboBox { Height = 34, FontSize = 12 };
            foreach (var lbl in XumaAmcLabels) _setXamcBox.Items.Add(lbl);
            amcCol.Children.Add(_setXamcBox);
            Grid.SetColumn(amcCol, isDevMode ? 2 : 0);
            xumaGrid.Children.Add(amcCol);
            stack.Children.Add(xumaGrid);

            _setDebugChk = new CheckBox
            {
                Content = "Mostrar janela de console/logs do engine ao iniciar (debug)",
                Foreground = BrushHex("#CBD5E1"),
                FontFamily = new FontFamily("Segoe UI"),
                FontSize = 12.5,
                Margin = new Thickness(0, 0, 0, 12)
            };
            stack.Children.Add(_setDebugChk);

            var utilRow = new WrapPanel { Margin = new Thickness(0, 0, 0, 14) };
            var fullWarmBtn = new Button
            {
                Height = 32,
                Padding = new Thickness(12, 0, 12, 0),
                Margin = new Thickness(0, 0, 8, 6),
                Cursor = Cursors.Hand,
                Content = new TextBlock { Text = "⚡ WARM-UP COMPLETO (~10 GB LIVRES)", Foreground = BrushHex("#38BDF8"), FontSize = 11, FontWeight = FontWeights.SemiBold }
            };
            fullWarmBtn.Template = MakeRoundedButtonTemplate(6, "#14273D", "#1C3858", "#0E1D2E");
            fullWarmBtn.Click += async (s, e) =>
            {
                _settingsOverlay.Visibility = Visibility.Collapsed;
                await RunWarmupAsync(true, false);
            };
            utilRow.Children.Add(fullWarmBtn);

            var openLogsBtn = new Button
            {
                Height = 32,
                Padding = new Thickness(12, 0, 12, 0),
                Margin = new Thickness(0, 0, 8, 6),
                Cursor = Cursors.Hand,
                Content = new TextBlock { Text = "ABRIR LOGS", Foreground = BrushHex("#CBD5E1"), FontSize = 11, FontWeight = FontWeights.SemiBold }
            };
            openLogsBtn.Template = MakeRoundedButtonTemplate(6, "#1E293B", "#2E3F5C", "#161E2C");
            openLogsBtn.Click += (s, e) =>
            {
                string logs = System.IO.Path.Combine(LauncherConfig.VictoryHome, "logs");
                Directory.CreateDirectory(logs);
                Process.Start("explorer.exe", logs);
            };
            utilRow.Children.Add(openLogsBtn);

            var openVmBtn = new Button
            {
                Height = 32,
                Padding = new Thickness(12, 0, 12, 0),
                Margin = new Thickness(0, 0, 8, 6),
                Cursor = Cursors.Hand,
                ToolTip = LocaleHelper.T(
                    "Abrir Memória Virtual (Pagefile) do Windows — recomendado: Inicial 16384 MB / Máximo 32768 MB",
                    "Open Windows Virtual Memory (Pagefile) — recommended: Initial 16384 MB / Max 32768 MB",
                    "Abrir Memoria Virtual (Pagefile) de Windows — recomendado: Inicial 16384 MB / Máximo 32768 MB"),
                Content = new TextBlock
                {
                    Text = LocaleHelper.T("⚙ MEMÓRIA VIRTUAL", "⚙ VIRTUAL MEMORY", "⚙ MEMORIA VIRTUAL"),
                    Foreground = BrushHex("#FDE68A"),
                    FontSize = 11,
                    FontWeight = FontWeights.SemiBold
                }
            };
            openVmBtn.Template = MakeRoundedButtonTemplate(6, "#3B2611", "#573818", "#2B1B0C");
            openVmBtn.Click += (s, e) => OpenWindowsVirtualMemorySettings();
            utilRow.Children.Add(openVmBtn);

            var resetPresetBtn = new Button
            {
                Height = 32,
                Padding = new Thickness(12, 0, 12, 0),
                Margin = new Thickness(0, 0, 0, 6),
                Cursor = Cursors.Hand,
                Content = new TextBlock { Text = "✨ APLICAR RECOMENDADO (PC)", Foreground = BrushHex("#93C5FD"), FontSize = 11, FontWeight = FontWeights.SemiBold }
            };
            resetPresetBtn.Template = MakeRoundedButtonTemplate(6, "#17253B", "#203657", "#111C2D");
            resetPresetBtn.Click += (s, e) =>
            {
                ApplyRecommendedForThisPc(true);
            };
            utilRow.Children.Add(resetPresetBtn);

            var benchBtn = new Button
            {
                Height = 32,
                Padding = new Thickness(12, 0, 12, 0),
                Margin = new Thickness(8, 0, 0, 6),
                Cursor = Cursors.Hand,
                Content = new TextBlock { Text = "⚡ BENCHMARK D3D12 vs VULKAN", Foreground = BrushHex("#86EFAC"), FontSize = 11, FontWeight = FontWeights.SemiBold }
            };
            benchBtn.Template = MakeRoundedButtonTemplate(6, "#123322", "#1A4D33", "#0D2619");
            benchBtn.Click += async (s, e) =>
            {
                string cli = System.IO.Path.Combine(System.IO.Path.GetDirectoryName(_victoryExe) ?? "", "xuma-cli.exe");
                if (!File.Exists(cli))
                {
                    MessageBox.Show("xuma-cli.exe não encontrado na pasta do GTA6-XUMA.", "XUMA Benchmark", MessageBoxButton.OK, MessageBoxImage.Warning);
                    return;
                }
                benchBtn.IsEnabled = false;
                try
                {
                    string cachePath = System.IO.Path.Combine(LauncherConfig.VictoryHome, "xuma-bench-cache.toml");
                    string output = await Task.Run(() =>
                    {
                        var p = new ProcessStartInfo
                        {
                            FileName = cli,
                            Arguments = "bench --iterations 32 --payload-mb 8 --cache-path \"" + cachePath + "\"",
                            UseShellExecute = false,
                            RedirectStandardOutput = true,
                            RedirectStandardError = true,
                            CreateNoWindow = true
                        };
                        using (var proc = Process.Start(p))
                        {
                            string o = proc.StandardOutput.ReadToEnd();
                            string err = proc.StandardError.ReadToEnd();
                            proc.WaitForExit();
                            return string.IsNullOrWhiteSpace(o) ? err : o;
                        }
                    });
                    MessageBox.Show(output, "XUMA Engine — Benchmark Real D3D12 vs Vulkan", MessageBoxButton.OK, MessageBoxImage.Information);
                }
                catch (Exception ex)
                {
                    MessageBox.Show("Erro ao executar benchmark: " + ex.Message, "XUMA Benchmark", MessageBoxButton.OK, MessageBoxImage.Error);
                }
                finally
                {
                    benchBtn.IsEnabled = true;
                }
            };
            if (isDevMode) utilRow.Children.Add(benchBtn);

            var xuma3dBtn = new Button
            {
                Height = 32,
                Padding = new Thickness(12, 0, 12, 0),
                Margin = new Thickness(8, 0, 0, 6),
                Cursor = Cursors.Hand,
                Content = new TextBlock { Text = "▶ XUMA 3D DEMO (PBR)", Foreground = BrushHex("#93C5FD"), FontSize = 11, FontWeight = FontWeights.SemiBold }
            };
            xuma3dBtn.Template = MakeRoundedButtonTemplate(6, "#13294B", "#1E3F73", "#0D1D36");
            xuma3dBtn.Click += (s, e) =>
            {
                string demo = System.IO.Path.Combine(System.IO.Path.GetDirectoryName(_victoryExe) ?? "", "xuma-parity-demo.exe");
                if (!File.Exists(demo))
                {
                    MessageBox.Show("xuma-parity-demo.exe não encontrado na pasta do GTA6-XUMA.", "XUMA 3D Demo", MessageBoxButton.OK, MessageBoxImage.Warning);
                    return;
                }
                string sel = (_setBackendBox != null && _setBackendBox.SelectedItem != null ? _setBackendBox.SelectedItem.ToString() : "AUTO").ToLowerInvariant();
                string backendArg = sel.Contains("vulkan") ? "vulkan" : "d3d12";
                try
                {
                    Process.Start(new ProcessStartInfo
                    {
                        FileName = demo,
                        Arguments = "--backend " + backendArg + " --width 1280 --height 720",
                        WorkingDirectory = System.IO.Path.GetDirectoryName(demo) ?? "",
                        UseShellExecute = true
                    });
                }
                catch (Exception ex)
                {
                    MessageBox.Show("Erro ao abrir XUMA 3D Demo: " + ex.Message, "XUMA 3D Demo", MessageBoxButton.OK, MessageBoxImage.Error);
                }
            };
            if (isDevMode) utilRow.Children.Add(xuma3dBtn);

            var xumaRtBtn = new Button
            {
                Height = 32,
                Padding = new Thickness(12, 0, 12, 0),
                Margin = new Thickness(8, 0, 0, 6),
                Cursor = Cursors.Hand,
                Content = new TextBlock { Text = "✦ XUMA RAY TRACING", Foreground = BrushHex("#FDE68A"), FontSize = 11, FontWeight = FontWeights.SemiBold }
            };
            xumaRtBtn.Template = MakeRoundedButtonTemplate(6, "#3B2A10", "#573E18", "#261B0A");
            xumaRtBtn.Click += async (s, e) =>
            {
                string rtExe = System.IO.Path.Combine(System.IO.Path.GetDirectoryName(_victoryExe) ?? "", "xuma-rt-sandbox.exe");
                if (!File.Exists(rtExe))
                {
                    MessageBox.Show("xuma-rt-sandbox.exe não encontrado na pasta do GTA6-XUMA.", "XUMA Ray Tracing", MessageBoxButton.OK, MessageBoxImage.Warning);
                    return;
                }
                xumaRtBtn.IsEnabled = false;
                try
                {
                    string outDir = System.IO.Path.Combine(LauncherConfig.VictoryHome, "xuma-rt-out");
                    string output = await Task.Run(() =>
                    {
                        var p = new ProcessStartInfo
                        {
                            FileName = rtExe,
                            Arguments = "--width 1280 --height 720 --spp 1 --out-dir \"" + outDir + "\"",
                            UseShellExecute = false,
                            RedirectStandardOutput = true,
                            RedirectStandardError = true,
                            CreateNoWindow = true
                        };
                        using (var proc = Process.Start(p))
                        {
                            string o = proc.StandardOutput.ReadToEnd();
                            string err = proc.StandardError.ReadToEnd();
                            proc.WaitForExit();
                            return string.IsNullOrWhiteSpace(o) ? err : o;
                        }
                    });
                    MessageBox.Show(output, "XUMA Engine — Hardware Ray Tracing (DXR 1.1 vs Vulkan)", MessageBoxButton.OK, MessageBoxImage.Information);
                }
                catch (Exception ex)
                {
                    MessageBox.Show("Erro ao executar XUMA RT: " + ex.Message, "XUMA Ray Tracing", MessageBoxButton.OK, MessageBoxImage.Error);
                }
                finally
                {
                    xumaRtBtn.IsEnabled = true;
                }
            };
            if (isDevMode) utilRow.Children.Add(xumaRtBtn);

            var xumaLabBtn = new Button
            {
                Height = 32,
                Padding = new Thickness(12, 0, 12, 0),
                Margin = new Thickness(8, 0, 0, 6),
                Cursor = Cursors.Hand,
                Content = new TextBlock { Text = "🧪 XUMA COMPAT LAB", Foreground = BrushHex("#D8B4FE"), FontSize = 11, FontWeight = FontWeights.SemiBold }
            };
            xumaLabBtn.Template = MakeRoundedButtonTemplate(6, "#2E1645", "#432163", "#1E0E2E");
            xumaLabBtn.Click += async (s, e) =>
            {
                string labExe = System.IO.Path.Combine(System.IO.Path.GetDirectoryName(_victoryExe) ?? "", "xuma-compat-lab.exe");
                if (!File.Exists(labExe))
                {
                    MessageBox.Show("xuma-compat-lab.exe não encontrado na pasta do GTA6-XUMA.", "XUMA Compat Lab", MessageBoxButton.OK, MessageBoxImage.Warning);
                    return;
                }
                xumaLabBtn.IsEnabled = false;
                try
                {
                    string outDir = System.IO.Path.Combine(LauncherConfig.VictoryHome, "xuma-compat-out");
                    string output = await Task.Run(() =>
                    {
                        var p = new ProcessStartInfo
                        {
                            FileName = labExe,
                            Arguments = "--profile xbox-series-x --out-dir \"" + outDir + "\"",
                            UseShellExecute = false,
                            RedirectStandardOutput = true,
                            RedirectStandardError = true,
                            CreateNoWindow = true
                        };
                        using (var proc = Process.Start(p))
                        {
                            string o = proc.StandardOutput.ReadToEnd();
                            string err = proc.StandardError.ReadToEnd();
                            proc.WaitForExit();
                            return string.IsNullOrWhiteSpace(o) ? err : o;
                        }
                    });
                    MessageBox.Show(output, "XUMA Xbox Compatibility Lab (2→10 GB + RT)", MessageBoxButton.OK, MessageBoxImage.Information);
                }
                catch (Exception ex)
                {
                    MessageBox.Show("Erro ao executar XUMA Compat Lab: " + ex.Message, "XUMA Compat Lab", MessageBoxButton.OK, MessageBoxImage.Error);
                }
                finally
                {
                    xumaLabBtn.IsEnabled = true;
                }
            };
            if (isDevMode) utilRow.Children.Add(xumaLabBtn);
            stack.Children.Add(utilRow);

            var btns = new StackPanel { Orientation = Orientation.Horizontal, HorizontalAlignment = HorizontalAlignment.Right };
            var cancelBtn = new Button
            {
                Width = 100,
                Height = 36,
                Cursor = Cursors.Hand,
                Content = new TextBlock { Text = "FECHAR", Foreground = BrushHex("#CBD5E1"), FontWeight = FontWeights.SemiBold, FontSize = 12 }
            };
            cancelBtn.Template = MakeRoundedButtonTemplate(7, "#1E293B", "#2D3C54", "#151E2C");
            cancelBtn.Click += (s, e) => _settingsOverlay.Visibility = Visibility.Collapsed;

            var saveBtn = new Button
            {
                Width = 130,
                Height = 36,
                Margin = new Thickness(10, 0, 0, 0),
                Cursor = Cursors.Hand,
                Content = new TextBlock { Text = "SALVAR", Foreground = Brushes.White, FontWeight = FontWeights.Bold, FontSize = 12 }
            };
            saveBtn.Template = MakeRoundedButtonTemplate(7, "#22C55E", "#2AD668", "#16A34A");
            saveBtn.Click += (s, e) =>
            {
                _cfg.PlayerName = LauncherConfig.SanitizeGamertag(_setPlayerBox.Text);
                _cfg.GameExePath = _setPathBox.Text.Trim();
                _cfg.UpdateRepo = _setRepoBox.Text.Trim();
                _cfg.ShowDebugConsole = _setDebugChk.IsChecked == true;
                if (_setControlsBox.SelectedIndex >= 0)
                    _cfg.ControlsMode = ControllerDetector.ControlsChoices[_setControlsBox.SelectedIndex].Value;
                if (_setPromptsBox.SelectedIndex >= 0)
                    _cfg.PromptsLayout = ControllerDetector.PromptsChoices[_setPromptsBox.SelectedIndex].Value;
                if (_setGameLangBox.SelectedIndex >= 0)
                    _cfg.GameLocale = _gameLocaleChoices[_setGameLangBox.SelectedIndex].Value;
                string prevUiLang = _cfg.LauncherLang ?? "";
                if (_setUiLangBox.SelectedIndex >= 0)
                    _cfg.LauncherLang = _uiLangChoices[_setUiLangBox.SelectedIndex].Value;
                if (_setBackendBox != null && _setBackendBox.SelectedIndex >= 0 && _setBackendBox.SelectedIndex < XumaBackendValues.Length)
                    _cfg.XumaBackend = XumaBackendValues[_setBackendBox.SelectedIndex];
                if (_setXamcBox != null && _setXamcBox.SelectedIndex >= 0 && _setXamcBox.SelectedIndex < XumaAmcValues.Length)
                    _cfg.XumaAmcMode = XumaAmcValues[_setXamcBox.SelectedIndex];
                _cfg.Save();
                UpdateVictorySettingKeys();
                _syncingUi = true;
                _controlsBox.SelectedIndex = ControllerDetector.IndexOf(ControllerDetector.ControlsChoices, _cfg.ControlsMode);
                _promptsBox.SelectedIndex = ControllerDetector.IndexOf(ControllerDetector.PromptsChoices, _cfg.PromptsLayout);
                _gameLangBox.SelectedIndex = LocaleHelper.IndexOf(_gameLocaleChoices, _cfg.GameLocale);
                _syncingUi = false;
                _topPlayerText.Text = "👤  " + _cfg.PlayerName;
                LoadHeroSplash();
                UpdatePathLabel();
                UpdateActiveProfileBanner();
                _settingsOverlay.Visibility = Visibility.Collapsed;
                if (!string.Equals(prevUiLang, _cfg.LauncherLang ?? "", StringComparison.OrdinalIgnoreCase))
                {
                    LocaleHelper.ApplyUiLang(_cfg.LauncherLang);
                    MessageBox.Show(
                        LocaleHelper.T(
                            "Idioma do launcher salvo! Feche e abra o GTA6-XUMA novamente para aplicar a interface no novo idioma.",
                            "Launcher language saved! Reopen GTA6-XUMA to apply the interface in the new language.",
                            "¡Idioma del launcher guardado! Vuelve a abrir GTA6-XUMA para aplicar la interfaz en el nuevo idioma."),
                        "GTA6-XUMA", MessageBoxButton.OK, MessageBoxImage.Information);
                }
            };
            btns.Children.Add(cancelBtn);
            btns.Children.Add(saveBtn);
            stack.Children.Add(btns);

            modal.Child = stack;
            overlay.Children.Add(modal);
            return overlay;
        }

        private Grid BuildSavesOverlay()
        {
            var overlay = new Grid { Background = BrushHex("#CC06090F"), Visibility = Visibility.Collapsed };
            var modal = new Border
            {
                Width = 700,
                MaxHeight = 590,
                VerticalAlignment = VerticalAlignment.Center,
                HorizontalAlignment = HorizontalAlignment.Center,
                CornerRadius = new CornerRadius(14),
                Background = BrushHex("#131A26"),
                BorderBrush = BrushHex("#2D3B54"),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(26, 22, 26, 22),
                Effect = new DropShadowEffect { BlurRadius = 32, ShadowDepth = 8, Opacity = 0.85, Color = Colors.Black }
            };

            var stack = new StackPanel();
            stack.Children.Add(new TextBlock
            {
                Text = "💾  Gerenciador de Save Games",
                FontFamily = new FontFamily("Segoe UI"),
                FontWeight = FontWeights.Bold,
                FontSize = 21,
                Foreground = Brushes.White
            });

            _savesInfoText = new TextBlock
            {
                Text = "Detectando pasta de saves...",
                FontFamily = new FontFamily("Segoe UI"),
                FontSize = 12,
                Foreground = BrushHex("#94A3B8"),
                Margin = new Thickness(0, 5, 0, 14),
                TextWrapping = TextWrapping.Wrap
            };
            stack.Children.Add(_savesInfoText);

            // Top Action Row: Create Backup + Import + Export + Open Folder
            var createRow = new Grid { Margin = new Thickness(0, 0, 0, 12) };
            createRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            createRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            _backupLabelBox = new TextBox
            {
                Height = 36,
                Background = BrushHex("#0B1018"),
                Foreground = Brushes.White,
                BorderBrush = BrushHex("#2D3B54"),
                Padding = new Thickness(10, 7, 10, 7),
                FontSize = 12.5,
                Text = "Backup"
            };
            Grid.SetColumn(_backupLabelBox, 0);
            createRow.Children.Add(_backupLabelBox);

            var createBtn = new Button
            {
                Height = 36,
                Padding = new Thickness(16, 0, 16, 0),
                Margin = new Thickness(8, 0, 0, 0),
                Cursor = Cursors.Hand,
                Content = new TextBlock { Text = "+ CRIAR BACKUP AGORA", Foreground = Brushes.White, FontWeight = FontWeights.Bold, FontSize = 12 }
            };
            createBtn.Template = MakeRoundedButtonTemplate(6, "#22C55E", "#2AD668", "#16A34A");
            createBtn.Click += (s, e) => CreateSaveBackup(_backupLabelBox.Text.Trim(), true);
            Grid.SetColumn(createBtn, 1);
            createRow.Children.Add(createBtn);
            stack.Children.Add(createRow);

            var toolsRow = new StackPanel { Orientation = Orientation.Horizontal, Margin = new Thickness(0, 0, 0, 14) };
            var expBtn = MakeSmallActionBtn("EXPORTAR SAVE (.ZIP)", "#2563EB", "#3B82F6");
            expBtn.Click += (s, e) => ExportCurrentSaveZip();
            var impBtn = MakeSmallActionBtn("IMPORTAR SAVE (.ZIP)", "#0EA5E9", "#38BDF8");
            impBtn.Margin = new Thickness(8, 0, 0, 0);
            impBtn.Click += (s, e) => ImportSaveZip();
            var openDirBtn = MakeSmallActionBtn("ABRIR PASTA DE SAVES", "#1E293B", "#2F405E");
            openDirBtn.Margin = new Thickness(8, 0, 0, 0);
            openDirBtn.Click += (s, e) =>
            {
                string dir = FindActiveSavesDir();
                if (string.IsNullOrEmpty(dir)) dir = System.IO.Path.Combine(LauncherConfig.VictoryHome, "data");
                Directory.CreateDirectory(dir);
                Process.Start("explorer.exe", dir);
            };
            toolsRow.Children.Add(expBtn);
            toolsRow.Children.Add(impBtn);
            toolsRow.Children.Add(openDirBtn);
            stack.Children.Add(toolsRow);

            stack.Children.Add(new TextBlock
            {
                Text = "BACKUPS SALVOS (restaurar cria um backup automático de segurança antes):",
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 10.5,
                Foreground = BrushHex("#7E90AA"),
                Margin = new Thickness(0, 0, 0, 6)
            });

            var scroll = new ScrollViewer
            {
                Height = 250,
                VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                Background = BrushHex("#0C111B"),
                Padding = new Thickness(8)
            };
            var listBorder = new Border
            {
                CornerRadius = new CornerRadius(8),
                BorderBrush = BrushHex("#222E42"),
                BorderThickness = new Thickness(1),
                ClipToBounds = true,
                Child = scroll
            };
            _backupsListPanel = new StackPanel();
            scroll.Content = _backupsListPanel;
            stack.Children.Add(listBorder);

            var closeRow = new StackPanel { Orientation = Orientation.Horizontal, HorizontalAlignment = HorizontalAlignment.Right, Margin = new Thickness(0, 14, 0, 0) };
            var closeBtn = new Button
            {
                Width = 110,
                Height = 36,
                Cursor = Cursors.Hand,
                Content = new TextBlock { Text = "FECHAR", Foreground = BrushHex("#CBD5E1"), FontWeight = FontWeights.SemiBold, FontSize = 12 }
            };
            closeBtn.Template = MakeRoundedButtonTemplate(7, "#1E293B", "#2D3C54", "#151E2C");
            closeBtn.Click += (s, e) => _savesOverlay.Visibility = Visibility.Collapsed;
            closeRow.Children.Add(closeBtn);
            stack.Children.Add(closeRow);

            modal.Child = stack;
            overlay.Children.Add(modal);
            return overlay;
        }

        private Grid BuildReportOverlay()
        {
            var overlay = new Grid { Background = BrushHex("#CC06090F"), Visibility = Visibility.Collapsed };
            var modal = new Border
            {
                Width = 760,
                MaxHeight = 680,
                VerticalAlignment = VerticalAlignment.Center,
                HorizontalAlignment = HorizontalAlignment.Center,
                CornerRadius = new CornerRadius(14),
                Background = BrushHex("#131A26"),
                BorderBrush = BrushHex("#2D3B54"),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(26, 20, 26, 20),
                Effect = new DropShadowEffect { BlurRadius = 32, ShadowDepth = 8, Opacity = 0.85, Color = Colors.Black }
            };

            var stack = new StackPanel();
            stack.Children.Add(new TextBlock
            {
                Text = "📊  Reportar Desempenho & Hardware (Opcional)",
                FontFamily = new FontFamily("Segoe UI"),
                FontWeight = FontWeights.Bold,
                FontSize = 20,
                Foreground = Brushes.White
            });
            stack.Children.Add(new TextBlock
            {
                Text = "Ajude a otimizar o GTA6-XUMA para mais placas e processadores! Nada é enviado automaticamente: revise abaixo os dados exatos (seu nome de usuário do Windows, caminhos pessoais e saves são removidos automaticamente).",
                FontFamily = new FontFamily("Segoe UI"),
                FontSize = 11.5,
                Foreground = BrushHex("#94A3B8"),
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(0, 5, 0, 10)
            });

            stack.Children.Add(new TextBlock
            {
                Text = "O que aconteceu na gameplay? (opcional — ex.: FPS médio, travamentos, cena, texturas):",
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 11.5,
                Foreground = BrushHex("#CBD5E1"),
                Margin = new Thickness(0, 0, 0, 4)
            });
            var notesRow = new Grid { Margin = new Thickness(0, 0, 0, 10) };
            notesRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            notesRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            _repNotesBox = new TextBox
            {
                Height = 34,
                Background = BrushHex("#0B1018"),
                Foreground = Brushes.White,
                BorderBrush = BrushHex("#2D3B54"),
                Padding = new Thickness(9, 6, 9, 6),
                FontSize = 12
            };
            Grid.SetColumn(_repNotesBox, 0);
            notesRow.Children.Add(_repNotesBox);

            var refreshRepBtn = new Button
            {
                Height = 34,
                Padding = new Thickness(12, 0, 12, 0),
                Margin = new Thickness(8, 0, 0, 0),
                Cursor = Cursors.Hand,
                Content = new TextBlock { Text = "🔄 ATUALIZAR PRÉVIA", Foreground = BrushHex("#E2E8F0"), FontWeight = FontWeights.SemiBold, FontSize = 11 }
            };
            refreshRepBtn.Template = MakeRoundedButtonTemplate(6, "#1E293B", "#2E3F5C", "#161E2C");
            refreshRepBtn.Click += async (s, e) => await RefreshReportPreviewAsync();
            Grid.SetColumn(refreshRepBtn, 1);
            notesRow.Children.Add(refreshRepBtn);
            stack.Children.Add(notesRow);

            stack.Children.Add(new TextBlock
            {
                Text = "PRÉVIA EXATA DO RELATÓRIO QUE SERÁ COMPARTILHADO (SANITIZADO):",
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 10,
                Foreground = BrushHex("#7E90AA"),
                Margin = new Thickness(0, 0, 0, 4)
            });

            _repPreviewBox = new TextBox
            {
                Height = 250,
                IsReadOnly = true,
                AcceptsReturn = true,
                TextWrapping = TextWrapping.NoWrap,
                VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
                HorizontalScrollBarVisibility = ScrollBarVisibility.Auto,
                Background = BrushHex("#0B1018"),
                Foreground = BrushHex("#CBD5E1"),
                BorderBrush = BrushHex("#24324A"),
                FontFamily = new FontFamily("Consolas"),
                FontSize = 11,
                Padding = new Thickness(10, 8, 10, 8),
                Margin = new Thickness(0, 0, 0, 10)
            };
            stack.Children.Add(_repPreviewBox);

            var consentBorder = new Border
            {
                CornerRadius = new CornerRadius(7),
                Background = BrushHex("#0F1D18"),
                BorderBrush = BrushHex("#1E4D3B"),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(10, 8, 10, 8),
                Margin = new Thickness(0, 0, 0, 8)
            };
            _repConsentChk = new CheckBox
            {
                Content = new TextBlock
                {
                    Text = "Autorizo compartilhar o perfil completo de hardware e as métricas sanitizadas dos logs de desempenho acima com o repositório do GTA6-XUMA.",
                    Foreground = BrushHex("#D1FAE5"),
                    FontFamily = new FontFamily("Segoe UI Semibold"),
                    FontSize = 11.5,
                    TextWrapping = TextWrapping.Wrap
                },
                VerticalContentAlignment = VerticalAlignment.Center
            };
            _repConsentChk.Checked += (s, e) => UpdateReportButtonsState();
            _repConsentChk.Unchecked += (s, e) => UpdateReportButtonsState();
            consentBorder.Child = _repConsentChk;
            stack.Children.Add(consentBorder);

            _repStatusText = new TextBlock
            {
                Text = "Marque a caixa de autorização acima para liberar o envio ao GitHub ou a exportação do pacote .ZIP.",
                FontFamily = new FontFamily("Segoe UI"),
                FontSize = 11,
                Foreground = BrushHex("#94A3B8"),
                Margin = new Thickness(0, 0, 0, 12),
                TextWrapping = TextWrapping.Wrap
            };
            stack.Children.Add(_repStatusText);

            var btnDock = new DockPanel();
            var leftBtns = new StackPanel { Orientation = Orientation.Horizontal };

            _repSendGitHubBtn = new Button
            {
                Height = 36,
                Padding = new Thickness(14, 0, 14, 0),
                Cursor = Cursors.Hand,
                IsEnabled = false,
                Content = new TextBlock { Text = "🚀  ENVIAR NO GITHUB", Foreground = Brushes.White, FontWeight = FontWeights.Bold, FontSize = 11.5 }
            };
            _repSendGitHubBtn.Template = MakeRoundedButtonTemplate(7, "#22C55E", "#2AD668", "#16A34A");
            _repSendGitHubBtn.Click += async (s, e) => await SendReportToGitHubAsync();
            leftBtns.Children.Add(_repSendGitHubBtn);

            _repExportZipBtn = new Button
            {
                Height = 36,
                Padding = new Thickness(14, 0, 14, 0),
                Margin = new Thickness(8, 0, 0, 0),
                Cursor = Cursors.Hand,
                IsEnabled = false,
                Content = new TextBlock { Text = "💾  EXPORTAR PACOTE (.ZIP)", Foreground = Brushes.White, FontWeight = FontWeights.SemiBold, FontSize = 11.5 }
            };
            _repExportZipBtn.Template = MakeRoundedButtonTemplate(7, "#2563EB", "#3B82F6", "#1D4ED8");
            _repExportZipBtn.Click += async (s, e) => await ExportReportZipAsync();
            leftBtns.Children.Add(_repExportZipBtn);

            _repCopyBtn = new Button
            {
                Height = 36,
                Padding = new Thickness(12, 0, 12, 0),
                Margin = new Thickness(8, 0, 0, 0),
                Cursor = Cursors.Hand,
                IsEnabled = false,
                Content = new TextBlock { Text = "📋 COPIAR", Foreground = BrushHex("#CBD5E1"), FontWeight = FontWeights.SemiBold, FontSize = 11.5 }
            };
            _repCopyBtn.Template = MakeRoundedButtonTemplate(7, "#1E293B", "#2E3F5C", "#151E2C");
            _repCopyBtn.Click += (s, e) =>
            {
                if (_lastBundle != null && !string.IsNullOrEmpty(_lastBundle.Markdown))
                {
                    Clipboard.SetText(_lastBundle.Markdown);
                    _repStatusText.Text = "✓ Relatório sanitizado copiado para a área de transferência!";
                    _repStatusText.Foreground = BrushHex("#34D399");
                }
            };
            leftBtns.Children.Add(_repCopyBtn);

            DockPanel.SetDock(leftBtns, Dock.Left);
            btnDock.Children.Add(leftBtns);

            var closeRepBtn = new Button
            {
                Width = 96,
                Height = 36,
                HorizontalAlignment = HorizontalAlignment.Right,
                Cursor = Cursors.Hand,
                Content = new TextBlock { Text = "FECHAR", Foreground = BrushHex("#CBD5E1"), FontWeight = FontWeights.SemiBold, FontSize = 12 }
            };
            closeRepBtn.Template = MakeRoundedButtonTemplate(7, "#1E293B", "#2D3C54", "#151E2C");
            closeRepBtn.Click += (s, e) => _reportOverlay.Visibility = Visibility.Collapsed;
            DockPanel.SetDock(closeRepBtn, Dock.Right);
            btnDock.Children.Add(closeRepBtn);

            stack.Children.Add(btnDock);
            modal.Child = stack;
            overlay.Children.Add(modal);
            return overlay;
        }

        private void UpdateReportButtonsState()
        {
            bool ok = _repConsentChk != null && _repConsentChk.IsChecked == true && _lastBundle != null;
            if (_repSendGitHubBtn != null) _repSendGitHubBtn.IsEnabled = ok;
            if (_repExportZipBtn != null) _repExportZipBtn.IsEnabled = ok;
            if (_repCopyBtn != null) _repCopyBtn.IsEnabled = ok;
        }

        private async void OpenReportOverlay()
        {
            _repConsentChk.IsChecked = false;
            _repPreviewBox.Text = "Coletando dados de hardware e métricas do último log...";
            _repStatusText.Text = "Aguardando geração da prévia sanitizada...";
            _repStatusText.Foreground = BrushHex("#38BDF8");
            _reportOverlay.Visibility = Visibility.Visible;
            await RefreshReportPreviewAsync();
        }

        private async Task RefreshReportPreviewAsync()
        {
            string notes = _repNotesBox != null ? _repNotesBox.Text : "";
            string summary = _activeProfileLabel != null ? _activeProfileLabel.Text : "";
            var hw = _hwReport ?? new HardwareReport();
            var cfg = _cfg;
            var bundle = await Task.Run(() => PerformanceReportBuilder.Build(hw, cfg, summary, notes));
            _lastBundle = bundle;
            _repPreviewBox.Text = bundle.Markdown;
            _repStatusText.Text = string.IsNullOrEmpty(bundle.LatestLogPath)
                ? "Hardware coletado (nenhum log de gameplay encontrado ainda). Marque a caixa acima para liberar o envio."
                : "Prévia pronta com hardware + métricas da última gameplay. Marque a caixa acima para autorizar e enviar.";
            _repStatusText.Foreground = BrushHex("#94A3B8");
            UpdateReportButtonsState();
        }

        private async Task SendReportToGitHubAsync()
        {
            if (_repConsentChk.IsChecked != true) return;
            await RefreshReportPreviewAsync();
            if (_lastBundle == null) return;

            string repo = (_cfg.UpdateRepo ?? "").Trim().Trim('/');
            if (string.IsNullOrEmpty(repo)) repo = AppMeta.DefaultUpdateRepo;
            if (string.IsNullOrEmpty(repo)) repo = "yonsko-xuma/GTA6-XUMA";

            try { Clipboard.SetText(_lastBundle.Markdown); } catch { }

            string body = _lastBundle.Markdown;
            bool truncated = false;
            if (body.Length > 4800)
            {
                body = body.Substring(0, 4800) + "\n\n_(Relatório completo copiado na área de transferência — pressione Ctrl+V para substituir se desejar o texto inteiro)_";
                truncated = true;
            }

            string url = "https://github.com/" + repo + "/issues/new?labels=performance-report&title=" +
                Uri.EscapeDataString(_lastBundle.Title) + "&body=" + Uri.EscapeDataString(body);
            try
            {
                Process.Start(url);
                _repStatusText.Text = truncated
                    ? "✓ Página do GitHub aberta e relatório completo copiado (Ctrl+V se quiser colar completo). Clique em 'Create' no GitHub!"
                    : "✓ Página do GitHub aberta com tudo preenchido! Basta clicar em 'Create' (Enviar) no navegador.";
                _repStatusText.Foreground = BrushHex("#34D399");
            }
            catch (Exception ex)
            {
                MessageBox.Show("Erro ao abrir o navegador:\n" + ex.Message, "GTA6-XUMA", MessageBoxButton.OK, MessageBoxImage.Error);
            }
        }

        private async Task ExportReportZipAsync()
        {
            if (_repConsentChk.IsChecked != true) return;
            await RefreshReportPreviewAsync();
            if (_lastBundle == null) return;

            var dlg = new SaveFileDialog
            {
                Title = "Salvar Pacote de Diagnóstico GTA6-XUMA (.zip)",
                Filter = "Arquivo ZIP (*.zip)|*.zip",
                FileName = string.Format("GTA6-XUMA_Diagnostico_{0:yyyyMMdd-HHmm}.zip", DateTime.Now)
            };
            if (dlg.ShowDialog() != true) return;

            string tmp = System.IO.Path.Combine(System.IO.Path.GetTempPath(), "gta6-xuma-rep-" + Guid.NewGuid().ToString("N").Substring(0, 8));
            try
            {
                Directory.CreateDirectory(tmp);
                File.WriteAllText(System.IO.Path.Combine(tmp, "relatorio.md"), _lastBundle.Markdown, Encoding.UTF8);
                if (!string.IsNullOrEmpty(_lastBundle.SanitizedSettings))
                    File.WriteAllText(System.IO.Path.Combine(tmp, "victory-settings-sanitizado.txt"), _lastBundle.SanitizedSettings, Encoding.UTF8);
                if (!string.IsNullOrEmpty(_lastBundle.SanitizedLogTail))
                    File.WriteAllText(System.IO.Path.Combine(tmp, "ultimo-log-trecho-sanitizado.log"), _lastBundle.SanitizedLogTail, Encoding.UTF8);

                if (File.Exists(dlg.FileName)) File.Delete(dlg.FileName);
                ZipFile.CreateFromDirectory(tmp, dlg.FileName, CompressionLevel.Optimal, false);
                _repStatusText.Text = "✓ Pacote salvo em " + System.IO.Path.GetFileName(dlg.FileName) + "! Você pode arrastá-lo direto para a Issue no GitHub.";
                _repStatusText.Foreground = BrushHex("#34D399");
            }
            catch (Exception ex)
            {
                MessageBox.Show("Erro ao exportar pacote:\n" + ex.Message, "GTA6-XUMA", MessageBoxButton.OK, MessageBoxImage.Error);
            }
            finally
            {
                try { if (Directory.Exists(tmp)) Directory.Delete(tmp, true); } catch { }
            }
        }

        private string FindActiveSavesDir()
        {
            string dataRoot = System.IO.Path.Combine(LauncherConfig.VictoryHome, "data");
            if (!Directory.Exists(dataRoot)) return "";
            try
            {
                foreach (var titleDir in Directory.EnumerateDirectories(dataRoot))
                {
                    string saves = System.IO.Path.Combine(titleDir, "saves");
                    if (Directory.Exists(saves)) return saves;
                }
                foreach (var titleDir in Directory.EnumerateDirectories(dataRoot))
                {
                    return System.IO.Path.Combine(titleDir, "saves");
                }
            }
            catch { }
            return "";
        }

        private void OpenSavesOverlay()
        {
            RefreshSavesOverlay();
            _savesOverlay.Visibility = Visibility.Visible;
        }

        private void RefreshSavesOverlay()
        {
            string savesDir = FindActiveSavesDir();
            if (!string.IsNullOrEmpty(savesDir) && Directory.Exists(savesDir))
            {
                var files = Directory.EnumerateFiles(savesDir, "*", SearchOption.AllDirectories).ToList();
                long bytes = files.Sum(f => new FileInfo(f).Length);
                DateTime latest = files.Count > 0 ? files.Max(f => File.GetLastWriteTime(f)) : Directory.GetLastWriteTime(savesDir);
                _savesInfoText.Text = string.Format("Save ativo encontrado ({0} arquivos · {1:0.0} KB · último save: {2:dd/MM/yyyy HH:mm})\nPasta: {3}",
                    files.Count, bytes / 1024.0, latest, savesDir);
                _savesInfoText.Foreground = BrushHex("#34D399");
            }
            else
            {
                _savesInfoText.Text = "Nenhum save encontrado ainda — inicie o jogo uma vez para gerar a pasta de saves (você já pode importar um backup .zip depois de iniciar).";
                _savesInfoText.Foreground = BrushHex("#FBBF24");
            }

            _backupsListPanel.Children.Clear();
            Directory.CreateDirectory(LauncherConfig.BackupsDir);
            var zips = Directory.GetFiles(LauncherConfig.BackupsDir, "*.zip")
                .Select(p => new FileInfo(p))
                .OrderByDescending(f => f.LastWriteTime)
                .ToList();

            if (zips.Count == 0)
            {
                _backupsListPanel.Children.Add(new TextBlock
                {
                    Text = "Nenhum backup criado ainda. Digite um nome acima (ex: Missao-Barco) e clique em + CRIAR BACKUP AGORA.",
                    FontFamily = new FontFamily("Segoe UI"),
                    FontSize = 12,
                    Foreground = BrushHex("#64748B"),
                    Margin = new Thickness(8, 12, 8, 12),
                    TextWrapping = TextWrapping.Wrap
                });
                return;
            }

            foreach (var fi in zips)
            {
                var item = new Border
                {
                    CornerRadius = new CornerRadius(7),
                    Background = BrushHex("#141C2B"),
                    BorderBrush = BrushHex("#233047"),
                    BorderThickness = new Thickness(1),
                    Padding = new Thickness(12, 9, 12, 9),
                    Margin = new Thickness(0, 0, 0, 7)
                };
                var row = new DockPanel();

                var info = new StackPanel { VerticalAlignment = VerticalAlignment.Center };
                info.Children.Add(new TextBlock
                {
                    Text = System.IO.Path.GetFileNameWithoutExtension(fi.Name),
                    FontFamily = new FontFamily("Segoe UI Semibold"),
                    FontSize = 12.5,
                    Foreground = Brushes.White
                });
                info.Children.Add(new TextBlock
                {
                    Text = string.Format("{0:dd/MM/yyyy HH:mm}  ·  {1:0.0} KB", fi.LastWriteTime, fi.Length / 1024.0),
                    FontFamily = new FontFamily("Segoe UI"),
                    FontSize = 11,
                    Foreground = BrushHex("#8EA0BA")
                });
                DockPanel.SetDock(info, Dock.Left);

                var act = new StackPanel { Orientation = Orientation.Horizontal, HorizontalAlignment = HorizontalAlignment.Right, VerticalAlignment = VerticalAlignment.Center };
                string zipPath = fi.FullName;

                var restoreBtn = MakeSmallActionBtn("RESTAURAR", "#16A34A", "#22C55E");
                restoreBtn.Click += (s, e) => RestoreBackupZip(zipPath);
                act.Children.Add(restoreBtn);

                var delBtn = MakeSmallActionBtn("EXCLUIR", "#5B1E28", "#7F2A38");
                delBtn.Margin = new Thickness(6, 0, 0, 0);
                delBtn.Click += (s, e) =>
                {
                    if (MessageBox.Show("Excluir o backup '" + fi.Name + "'?", "GTA6-XUMA", MessageBoxButton.YesNo, MessageBoxImage.Question) == MessageBoxResult.Yes)
                    {
                        try { File.Delete(zipPath); } catch { }
                        RefreshSavesOverlay();
                    }
                };
                act.Children.Add(delBtn);

                DockPanel.SetDock(act, Dock.Right);
                row.Children.Add(act);
                row.Children.Add(info);
                item.Child = row;
                _backupsListPanel.Children.Add(item);
            }
        }

        private bool CreateSaveBackup(string label, bool showFeedback)
        {
            string savesDir = FindActiveSavesDir();
            if (string.IsNullOrEmpty(savesDir) || !Directory.Exists(savesDir))
            {
                if (showFeedback)
                    MessageBox.Show("Nenhuma pasta de saves ativa encontrada ainda.", "GTA6-XUMA", MessageBoxButton.OK, MessageBoxImage.Warning);
                return false;
            }
            try
            {
                Directory.CreateDirectory(LauncherConfig.BackupsDir);
                string safe = Regex.Replace(string.IsNullOrWhiteSpace(label) ? "Backup" : label, @"[^A-Za-z0-9_\- ]", "").Trim().Replace(' ', '_');
                if (safe.Length == 0) safe = "Backup";
                string fileName = string.Format("{0:yyyyMMdd-HHmmss}_{1}.zip", DateTime.Now, safe);
                string dst = System.IO.Path.Combine(LauncherConfig.BackupsDir, fileName);
                ZipFile.CreateFromDirectory(savesDir, dst, CompressionLevel.Optimal, false);
                RefreshSavesOverlay();
                if (showFeedback)
                    MessageBox.Show("Backup criado com sucesso:\n" + fileName, "GTA6-XUMA", MessageBoxButton.OK, MessageBoxImage.Information);
                return true;
            }
            catch (Exception ex)
            {
                if (showFeedback)
                    MessageBox.Show("Erro ao criar backup: " + ex.Message, "GTA6-XUMA", MessageBoxButton.OK, MessageBoxImage.Error);
                return false;
            }
        }

        private void ExportCurrentSaveZip()
        {
            string savesDir = FindActiveSavesDir();
            if (string.IsNullOrEmpty(savesDir) || !Directory.Exists(savesDir))
            {
                MessageBox.Show("Nenhum save ativo encontrado para exportar.", "GTA6-XUMA", MessageBoxButton.OK, MessageBoxImage.Warning);
                return;
            }
            var dlg = new SaveFileDialog
            {
                Title = "Exportar Save Game GTA6-XUMA",
                Filter = "Arquivo ZIP (*.zip)|*.zip",
                FileName = string.Format("GTA6-XUMA_Save_{0:yyyyMMdd-HHmm}.zip", DateTime.Now)
            };
            if (dlg.ShowDialog() == true)
            {
                try
                {
                    if (File.Exists(dlg.FileName)) File.Delete(dlg.FileName);
                    ZipFile.CreateFromDirectory(savesDir, dlg.FileName, CompressionLevel.Optimal, false);
                    MessageBox.Show("Save exportado com sucesso! Você já pode enviar este .zip para seus amigos.", "GTA6-XUMA", MessageBoxButton.OK, MessageBoxImage.Information);
                }
                catch (Exception ex)
                {
                    MessageBox.Show("Erro ao exportar save: " + ex.Message, "GTA6-XUMA", MessageBoxButton.OK, MessageBoxImage.Error);
                }
            }
        }

        private void ImportSaveZip()
        {
            var dlg = new OpenFileDialog
            {
                Title = "Importar Save Game (.zip)",
                Filter = "Arquivo ZIP (*.zip)|*.zip",
                CheckFileExists = true
            };
            if (dlg.ShowDialog() == true)
            {
                RestoreBackupZip(dlg.FileName);
            }
        }

        private void RestoreBackupZip(string zipPath)
        {
            if (_isRunningGame)
            {
                MessageBox.Show("Feche o jogo antes de restaurar ou importar um save!", "GTA6-XUMA", MessageBoxButton.OK, MessageBoxImage.Warning);
                return;
            }
            string savesDir = FindActiveSavesDir();
            if (string.IsNullOrEmpty(savesDir))
            {
                MessageBox.Show("Inicie o jogo pelo menos uma vez até a tela inicial para que o ID do título seja criado em %LOCALAPPDATA%\\victory\\data.", "GTA6-XUMA", MessageBoxButton.OK, MessageBoxImage.Warning);
                return;
            }
            if (MessageBox.Show("Restaurar/importar o save de:\n" + System.IO.Path.GetFileName(zipPath) + "\n\nUm backup automático do seu save atual será salvo antes.", "GTA6-XUMA", MessageBoxButton.YesNo, MessageBoxImage.Question) != MessageBoxResult.Yes)
                return;

            try
            {
                if (Directory.Exists(savesDir) && Directory.EnumerateFiles(savesDir, "*", SearchOption.AllDirectories).Any())
                {
                    CreateSaveBackup("auto_antes_restaurar", false);
                }
                if (Directory.Exists(savesDir)) Directory.Delete(savesDir, true);
                Directory.CreateDirectory(savesDir);
                ZipFile.ExtractToDirectory(zipPath, savesDir);
                RefreshSavesOverlay();
                MessageBox.Show("Save restaurado com sucesso!", "GTA6-XUMA", MessageBoxButton.OK, MessageBoxImage.Information);
            }
            catch (Exception ex)
            {
                MessageBox.Show("Erro ao restaurar save: " + ex.Message, "GTA6-XUMA", MessageBoxButton.OK, MessageBoxImage.Error);
            }
        }

        private async void OnLoaded(object sender, RoutedEventArgs e)
        {
            if (string.IsNullOrEmpty(_cfg.GameExePath) || !File.Exists(_cfg.GameExePath))
            {
                string found = await Task.Run(() => AutoDetectGameExe());
                if (!string.IsNullOrEmpty(found)) _cfg.GameExePath = found;
            }

            _topPlayerText.Text = "👤  " + _cfg.PlayerName;
            LoadHeroSplash();
            UpdatePathLabel();
            RefreshReadinessCards();
            UpdateActiveProfileBanner();
            await Task.Run(() => DetectHardwareAsync());
            RefreshDetectedControllerAsync();

            _controllerTimer = new DispatcherTimer();
            _controllerTimer.Interval = TimeSpan.FromSeconds(3.0);
            _controllerTimer.Tick += (ts, te) =>
            {
                if (!_isRunningGame) RefreshDetectedControllerAsync();
            };
            _controllerTimer.Start();

            if (!_cfg.SetupCompleted || string.IsNullOrEmpty(_cfg.GameExePath) || !File.Exists(_cfg.GameExePath))
            {
                // On first launch, pre-select the hardware-recommended preset automatically!
                if (!_cfg.SetupCompleted && _hwReport != null && !string.IsNullOrEmpty(_hwReport.RecommendedPresetId))
                {
                    _cfg.PresetId = _hwReport.RecommendedPresetId;
                    int idx = Array.FindIndex(PresetSpec.All, p => p.Id == _cfg.PresetId);
                    if (idx >= 0)
                    {
                        _syncingUi = true;
                        _presetBox.SelectedIndex = idx;
                        _syncingUi = false;
                    }
                }
                OpenWizard(0);
            }
            else if (!File.Exists(LauncherConfig.VictorySettingsPath))
            {
                WriteVictorySettings(PresetSpec.ById(_cfg.PresetId));
                UpdateActiveProfileBanner();
            }

            if (!string.IsNullOrWhiteSpace(_cfg.UpdateRepo))
            {
                await CheckForUpdatesAsync(false);
            }
        }

        private void ApplyRecommendedForThisPc(bool showFeedback)
        {
            if (_hwReport == null || string.IsNullOrEmpty(_hwReport.RecommendedPresetId)) return;
            var recPreset = PresetSpec.ById(_hwReport.RecommendedPresetId);
            _cfg.PresetId = recPreset.Id;
            _cfg.Save();
            _syncingUi = true;
            int idx = Array.FindIndex(PresetSpec.All, p => p.Id == recPreset.Id);
            if (idx >= 0) _presetBox.SelectedIndex = idx;
            _syncingUi = false;
            WriteVictorySettings(recPreset);
            UpdateActiveProfileBanner();
            if (showFeedback)
            {
                MessageBox.Show(
                    string.Format("Perfil recomendado aplicado para o seu PC!\n\nHardware: {0} ({1:0} GB VRAM) · {2:0} GB RAM\nPerfil: {3}\nMotivo: {4}",
                        _hwReport.GpuName, _hwReport.VramGb, _hwReport.RamGb, recPreset.Title, _hwReport.Reason),
                    "GTA6-XUMA — Recomendação Automática", MessageBoxButton.OK, MessageBoxImage.Information);
            }
        }

        private void UpdateHardwareRecommendationUi()
        {
            if (_hwReport == null) return;
            _hwRecTitleText.Text = string.Format("✨  ANÁLISE DO SEU PC ({0})  →  RECOMENDADO: {1}",
                _hwReport.TierLabel, _hwReport.RecommendedTitle);
            _hwRecSubText.Text = string.Format("{0}  ·  Frame Gen: {1}  ·  Ou selecione \"Personalizado (Custom)\" para manter seus ajustes do F1.",
                _hwReport.Reason, _hwReport.FgAdvice);
            if (_wizHwRecText != null)
            {
                _wizHwRecText.Text = string.Format("✨ Análise do seu PC ({0}): recomendamos \"{1}\". {2}",
                    _hwReport.TierLabel, _hwReport.RecommendedTitle, _hwReport.Reason);
            }
            if (_pagefileBanner != null)
            {
                if (_hwReport.LowPagefileWarning)
                {
                    bool critical = _hwReport.PagefileGb < 8.0 || _hwReport.CommitLimitGb < 36.0;
                    _pagefileBanner.Background = BrushHex(critical ? "#2E1215" : "#2A1B0E");
                    _pagefileBanner.BorderBrush = BrushHex(critical ? "#EF4444" : "#D97706");
                    _pagefileBannerTitle.Foreground = BrushHex(critical ? "#FCA5A5" : "#FBBF24");
                    _pagefileBannerTitle.Text = string.Format(
                        LocaleHelper.T(
                            "⚠  PAGEFILE DO WINDOWS BAIXO ({0:0.1} GB · Limite de Commit: {1:0.1} GB)",
                            "⚠  LOW WINDOWS PAGEFILE ({0:0.1} GB · Commit Limit: {1:0.1} GB)",
                            "⚠  PAGEFILE DE WINDOWS BAJO ({0:0.1} GB · Límite de Commit: {1:0.1} GB)"),
                        _hwReport.PagefileGb, _hwReport.CommitLimitGb);
                    _pagefileBannerSub.Text = LocaleHelper.T(
                        "GTA VI + compilação de shaders NVIDIA chegam a 32–44 GB de Commit. Aumente o Pagefile para 16–32 GB (Inicial 16384 MB / Máx 32768 MB) para zerar stutters e erros 0x8007000E.",
                        "GTA VI + NVIDIA shader compilation peaks at 32–44 GB Commit. Increase Pagefile to 16–32 GB (Initial 16384 MB / Max 32768 MB) to eliminate stutters and 0x8007000E errors.",
                        "GTA VI + compilación de shaders NVIDIA llega a 32–44 GB de Commit. Aumenta el Pagefile a 16–32 GB (Inicial 16384 MB / Máx 32768 MB) para evitar tirones y errores 0x8007000E.");
                    _pagefileBanner.Visibility = Visibility.Visible;
                }
                else
                {
                    _pagefileBanner.Visibility = Visibility.Collapsed;
                }
            }
        }

        private void OpenWindowsVirtualMemorySettings()
        {
            try
            {
                Process.Start(new ProcessStartInfo
                {
                    FileName = "SystemPropertiesPerformance.exe",
                    UseShellExecute = true
                });
                if (_statusSub != null)
                {
                    _statusSub.Text = LocaleHelper.T(
                        "⚙ Memória Virtual aberta: Avançado → Memória Virtual → Alterar → Inicial 16384 MB / Máx 32768 MB → Definir → OK (reinicie o PC).",
                        "⚙ Virtual Memory opened: Advanced → Virtual Memory → Change → Initial 16384 MB / Max 32768 MB → Set → OK (reboot PC).",
                        "⚙ Memoria Virtual abierta: Opciones avanzadas → Memoria virtual → Cambiar → Inicial 16384 MB / Máx 32768 MB → Establecer → Aceptar.");
                }
            }
            catch (Exception ex)
            {
                MessageBox.Show(
                    LocaleHelper.T(
                        "Não foi possível abrir SystemPropertiesPerformance.exe automaticamente:\n",
                        "Could not open SystemPropertiesPerformance.exe automatically:\n",
                        "No se pudo abrir SystemPropertiesPerformance.exe automáticamente:\n") + ex.Message,
                    "GTA6-XUMA", MessageBoxButton.OK, MessageBoxImage.Warning);
            }
        }

        private async void RefreshDetectedControllerAsync()
        {
            if (_detectingController) return;
            _detectingController = true;
            try
            {
                var info = await Task.Run(() => ControllerDetector.Detect());
                _detectedController = info;
                _detectedInputText.Text = info.DisplayName;
                _detectedInputDot.Fill = BrushHex(info.AccentHex);
                if (_setDetectedHint != null)
                {
                    _setDetectedHint.Text = "Detectado agora: " + info.DisplayName;
                    _setDetectedHint.Foreground = BrushHex(info.AccentHex);
                }
                UpdateActiveProfileBanner();
            }
            catch { }
            finally
            {
                _detectingController = false;
            }
        }

        private void SyncConfigFromVictorySettings()
        {
            var vmap = LauncherConfig.ReadVictorySettingsMap();
            string vCtrl;
            if (vmap.TryGetValue("VICTORY_CONTROLS", out vCtrl))
                _cfg.ControlsMode = LauncherConfig.NormalizeChoice(vCtrl);
            string vPrompts;
            if (vmap.TryGetValue("VICTORY_PROMPTS", out vPrompts))
                _cfg.PromptsLayout = LauncherConfig.NormalizeChoice(vPrompts);
            string vLocale;
            if (vmap.TryGetValue("VICTORY_LOCALE", out vLocale))
                _cfg.GameLocale = LocaleHelper.NormalizeLocale(vLocale);

            _syncingUi = true;
            _controlsBox.SelectedIndex = ControllerDetector.IndexOf(ControllerDetector.ControlsChoices, _cfg.ControlsMode);
            _promptsBox.SelectedIndex = ControllerDetector.IndexOf(ControllerDetector.PromptsChoices, _cfg.PromptsLayout);
            if (_gameLangBox != null)
                _gameLangBox.SelectedIndex = LocaleHelper.IndexOf(_gameLocaleChoices, _cfg.GameLocale);
            _syncingUi = false;
            UpdateActiveProfileBanner();
        }

        private void UpdateActiveProfileBanner()
        {
            if (_activeProfileLabel == null) return;
            var preset = PresetSpec.ById(_cfg.PresetId);
            var vmap = LauncherConfig.ReadVictorySettingsMap();

            string profileName = preset.Title;
            if (vmap.Count > 0)
            {
                string cProf = vmap.ContainsKey("VICTORY_MENU_CONSOLE") ? vmap["VICTORY_MENU_CONSOLE"] : preset.ConsoleProfile;
                string sRes = vmap.ContainsKey("VICTORY_MENU_S_RES") ? vmap["VICTORY_MENU_S_RES"] : preset.SeriesSRes;
                string xRes = vmap.ContainsKey("VICTORY_MENU_RES") ? vmap["VICTORY_MENU_RES"] : preset.SeriesXRes;
                string dlss = vmap.ContainsKey("VICTORY_MENU_DLSS") ? vmap["VICTORY_MENU_DLSS"] : preset.DlssMode;
                string fg = vmap.ContainsKey("VICTORY_MENU_FRAMEGEN") ? vmap["VICTORY_MENU_FRAMEGEN"] : preset.FrameGen;
                string room = vmap.ContainsKey("VICTORY_TEXTURE_ROOM_PERCENT") ? vmap["VICTORY_TEXTURE_ROOM_PERCENT"] : preset.RoomPct;
                string evict = vmap.ContainsKey("VICTORY_SLOT_EVICT_PERCENT") ? vmap["VICTORY_SLOT_EVICT_PERCENT"] : preset.EvictPct;

                PresetSpec matched = null;
                foreach (var p in PresetSpec.All)
                {
                    if (p.IsCustom) continue;
                    bool resOk = p.ConsoleProfile == "series-s"
                        ? string.Equals(sRes, p.SeriesSRes, StringComparison.OrdinalIgnoreCase)
                        : string.Equals(xRes, p.SeriesXRes, StringComparison.OrdinalIgnoreCase);
                    bool memOk = p.ConsoleProfile != "series-s" ||
                        (string.Equals(room, p.RoomPct, StringComparison.OrdinalIgnoreCase) ||
                         string.Equals(evict, p.EvictPct, StringComparison.OrdinalIgnoreCase));
                    if (string.Equals(cProf, p.ConsoleProfile, StringComparison.OrdinalIgnoreCase) &&
                        resOk &&
                        memOk &&
                        string.Equals(dlss, p.DlssMode, StringComparison.OrdinalIgnoreCase) &&
                        string.Equals(fg, p.FrameGen, StringComparison.OrdinalIgnoreCase))
                    {
                        matched = p;
                        break;
                    }
                }

                if (matched != null && !preset.IsCustom)
                {
                    profileName = matched.Title;
                }
                else
                {
                    string consoleLabel = string.Equals(cProf, "series-s", StringComparison.OrdinalIgnoreCase)
                        ? ("Series S " + sRes + "p")
                        : ("Series X " + xRes);
                    string fgLabel = (string.IsNullOrEmpty(fg) || fg == "0") ? "FG Off" : ("FG " + fg + "X");
                    profileName = string.Format("Personalizado ({0} · DLSS {1} · {2})", consoleLabel, dlss.ToUpperInvariant(), fgLabel);
                }
            }

            string ctrlLabel = string.IsNullOrEmpty(_cfg.ControlsMode)
                ? ("Auto (" + _detectedController.DisplayName + ")")
                : ControllerDetector.ShortLabelOf(ControllerDetector.ControlsChoices, _cfg.ControlsMode);
            string hudLabel = string.IsNullOrEmpty(_cfg.PromptsLayout)
                ? "Auto"
                : ControllerDetector.ShortLabelOf(ControllerDetector.PromptsChoices, _cfg.PromptsLayout);
            string langLabel = _gameLocaleChoices != null
                ? LocaleHelper.ShortLabelOf(_gameLocaleChoices, _cfg.GameLocale)
                : "Auto";

            _activeProfileLabel.Text = string.Format(
                LocaleHelper.T(
                    "PERFIL ATUAL: {0}   ·   CONTROLE: {1}   ·   HUD: {2}   ·   IDIOMA: {3}",
                    "ACTIVE PROFILE: {0}   ·   INPUT: {1}   ·   HUD: {2}   ·   LANG: {3}",
                    "PERFIL ACTUAL: {0}   ·   CONTROL: {1}   ·   HUD: {2}   ·   IDIOMA: {3}"),
                profileName, ctrlLabel, hudLabel, langLabel);
        }

        private void OpenWizard(int step)
        {
            _wizPathBox.Text = _cfg.GameExePath ?? "";
            _wizPlayerBox.Text = _cfg.PlayerName ?? "Player";
            int idx = Array.FindIndex(PresetSpec.All, p => p.Id == _cfg.PresetId);
            _wizPresetBox.SelectedIndex = idx >= 0 ? idx : 1;
            _wizControlsBox.SelectedIndex = ControllerDetector.IndexOf(ControllerDetector.ControlsChoices, _cfg.ControlsMode);
            _wizPromptsBox.SelectedIndex = ControllerDetector.IndexOf(ControllerDetector.PromptsChoices, _cfg.PromptsLayout);
            UpdateHardwareRecommendationUi();
            double freeGb = DiskSpaceHelper.FreeCacheDriveGb();
            string drv = DiskSpaceHelper.CacheDriveLetter();
            _wizDiskInfoText.Text = string.Format("Espaço livre em {0}: {1:0.0} GB  (Rápido: ~{2:0} GB · Completo: ~{3:0} GB)",
                drv, freeGb, AppMeta.WarmupQuickRequiredGb, AppMeta.WarmupFullRequiredGb);
            _wizDiskInfoText.Foreground = freeGb >= AppMeta.WarmupFullRequiredGb ? BrushHex("#34D399") : (freeGb >= AppMeta.WarmupQuickRequiredGb ? BrushHex("#FBBF24") : BrushHex("#F87171"));
            UpdateWizardHint();
            UpdateWizardDlssUi();
            SetWizardStep(step);
            _wizardOverlay.Visibility = Visibility.Visible;
        }

        private void SetWizardStep(int step)
        {
            _wizardStep = step;
            _wizStep1Panel.Visibility = step == 0 ? Visibility.Visible : Visibility.Collapsed;
            _wizStep2Panel.Visibility = step == 1 ? Visibility.Visible : Visibility.Collapsed;
            _wizStep3Panel.Visibility = step == 2 ? Visibility.Visible : Visibility.Collapsed;
            _wizBackBtn.Visibility = step == 0 ? Visibility.Collapsed : Visibility.Visible;

            if (step == 0)
            {
                _wizStepBadge.Text = "ASSISTENTE DE CONFIGURAÇÃO  ·  PASSO 1 DE 3";
                _wizTitle.Text = "Localizar Grand Theft Auto VI (Scarlett)";
                _wizDesc.Text = "O GTA6-XUMA busca automaticamente o arquivo game_scarlett_master.exe e carrega a arte oficial do jogo.";
                ((TextBlock)_wizNextBtn.Content).Text = "CONTINUAR  →";
            }
            else if (step == 1)
            {
                _wizStepBadge.Text = "ASSISTENTE DE CONFIGURAÇÃO  ·  PASSO 2 DE 3";
                _wizTitle.Text = "Conta, Preset Otimizado & DLSS";
                _wizDesc.Text = "Escolha o nome do seu perfil na seleção de conta e o preset (Series S 720p Quality + FG 2X já vem pré-selecionado).";
                ((TextBlock)_wizNextBtn.Content).Text = "CONTINUAR  →";
            }
            else
            {
                _wizStepBadge.Text = "ASSISTENTE DE CONFIGURAÇÃO  ·  PASSO 3 DE 3";
                _wizTitle.Text = "Pré-Inicialização (Warm-Up)";
                _wizDesc.Text = "Sem aviso de reinício de 20 segundos. Execute um Warm-Up rápido (~1 min) ou conclua para jogar agora.";
                ((TextBlock)_wizNextBtn.Content).Text = "CONCLUIR E ABRIR";
            }
        }

        private void WizardNext()
        {
            if (_wizardStep == 0)
            {
                string path = _wizPathBox.Text.Trim();
                if (string.IsNullOrEmpty(path) || !File.Exists(path))
                {
                    MessageBox.Show("Selecione o arquivo game_scarlett_master.exe antes de continuar.", "GTA6-XUMA", MessageBoxButton.OK, MessageBoxImage.Warning);
                    return;
                }
                _cfg.GameExePath = path;
                LoadHeroSplash();
                UpdatePathLabel();
                SetWizardStep(1);
            }
            else if (_wizardStep == 1)
            {
                _cfg.PlayerName = LauncherConfig.SanitizeGamertag(_wizPlayerBox.Text);
                _topPlayerText.Text = "👤  " + _cfg.PlayerName;
                int idx = Math.Max(0, _wizPresetBox.SelectedIndex);
                _cfg.PresetId = PresetSpec.All[idx].Id;
                if (_wizControlsBox.SelectedIndex >= 0)
                    _cfg.ControlsMode = ControllerDetector.ControlsChoices[_wizControlsBox.SelectedIndex].Value;
                if (_wizPromptsBox.SelectedIndex >= 0)
                    _cfg.PromptsLayout = ControllerDetector.PromptsChoices[_wizPromptsBox.SelectedIndex].Value;
                _syncingUi = true;
                _presetBox.SelectedIndex = idx;
                _controlsBox.SelectedIndex = ControllerDetector.IndexOf(ControllerDetector.ControlsChoices, _cfg.ControlsMode);
                _promptsBox.SelectedIndex = ControllerDetector.IndexOf(ControllerDetector.PromptsChoices, _cfg.PromptsLayout);
                _syncingUi = false;
                WriteVictorySettings(PresetSpec.All[idx]);
                UpdateActiveProfileBanner();
                SetWizardStep(2);
            }
            else
            {
                FinishWizard();
            }
        }

        private void FinishWizard()
        {
            _cfg.SetupCompleted = true;
            _cfg.Save();
            WriteVictorySettings(PresetSpec.ById(_cfg.PresetId));
            _wizardOverlay.Visibility = Visibility.Collapsed;
            RefreshReadinessCards();
        }

        private void UpdateWizardHint()
        {
            string p = _wizPathBox.Text.Trim();
            if (!string.IsNullOrEmpty(p) && File.Exists(p))
            {
                bool hasSplash = File.Exists(System.IO.Path.Combine(System.IO.Path.GetDirectoryName(p), "xbs_splash.png"));
                _wizDetectHint.Foreground = BrushHex("#34D399");
                _wizDetectHint.Text = hasSplash
                    ? "✓ Jogo detectado automaticamente! Arte xbs_splash.png carregada."
                    : "✓ Executável game_scarlett_master.exe localizado com sucesso.";
            }
            else
            {
                _wizDetectHint.Foreground = BrushHex("#FBBF24");
                _wizDetectHint.Text = "Não encontrado automaticamente. Clique em PROCURAR e selecione game_scarlett_master.exe.";
            }
        }

        private void UpdateWizardDlssUi()
        {
            bool ok = IsDlssInstalled();
            bool needsFsr = _hwReport != null && _hwReport.NeedsFsr3 && !IsFsrInstalled();
            if (ok && !needsFsr)
            {
                _wizDlssStatus.Text = "✓ NVIDIA Streamline / DLSS + Frame Gen SDK instalado e pronto.";
                _wizDlssStatus.Foreground = BrushHex("#34D399");
                _wizDlssBtn.Visibility = Visibility.Collapsed;
            }
            else if (ok && needsFsr)
            {
                _wizDlssStatus.Text = "DLSS OK · RTX 20/30 precisa do AMD FSR 3 SDK (~30 MB) para Frame Generation funcionar.";
                _wizDlssStatus.Foreground = BrushHex("#FBBF24");
                _wizDlssBtn.Content = "⬇ BAIXAR AMD FSR 3 FG (~30 MB)";
                _wizDlssBtn.Visibility = Visibility.Visible;
            }
            else
            {
                _wizDlssStatus.Text = "NVIDIA DLSS / Frame Gen SDK ainda não baixado (necessário para DLSS e FG 2X).";
                _wizDlssStatus.Foreground = BrushHex("#FBBF24");
                _wizDlssBtn.Content = "⬇ BAIXAR DLSS / FG SDK";
                _wizDlssBtn.Visibility = Visibility.Visible;
            }
            _wizDlssBtn.IsEnabled = true;
        }

        private void OpenSettingsOverlay(bool focusPlayer)
        {
            _setPlayerBox.Text = _cfg.PlayerName ?? "Player";
            _setPathBox.Text = _cfg.GameExePath ?? "";
            _setRepoBox.Text = _cfg.UpdateRepo ?? "";
            _setControlsBox.SelectedIndex = ControllerDetector.IndexOf(ControllerDetector.ControlsChoices, _cfg.ControlsMode);
            _setPromptsBox.SelectedIndex = ControllerDetector.IndexOf(ControllerDetector.PromptsChoices, _cfg.PromptsLayout);
            _setGameLangBox.SelectedIndex = LocaleHelper.IndexOf(_gameLocaleChoices, _cfg.GameLocale);
            _setUiLangBox.SelectedIndex = LocaleHelper.IndexOf(_uiLangChoices, _cfg.LauncherLang);
            if (_setBackendBox != null)
            {
                int bi = Array.IndexOf(XumaBackendValues, (_cfg.XumaBackend ?? "auto").ToLowerInvariant());
                _setBackendBox.SelectedIndex = bi >= 0 ? bi : 0;
            }
            if (_setXamcBox != null)
            {
                int xi = Array.IndexOf(XumaAmcValues, (_cfg.XumaAmcMode ?? "auto").ToLowerInvariant());
                _setXamcBox.SelectedIndex = xi >= 0 ? xi : 0;
            }
            _setDetectedHint.Text = LocaleHelper.T("Detectado agora: ", "Detected now: ", "Detectado ahora: ") + _detectedController.DisplayName;
            _setDetectedHint.Foreground = BrushHex(_detectedController.AccentHex);
            _setDebugChk.IsChecked = _cfg.ShowDebugConsole;
            _settingsOverlay.Visibility = Visibility.Visible;
            if (focusPlayer)
            {
                _setPlayerBox.Focus();
                _setPlayerBox.SelectAll();
            }
        }

        private void LoadHeroSplash()
        {
            try
            {
                string splash = null;
                if (!string.IsNullOrEmpty(_cfg.GameExePath) && File.Exists(_cfg.GameExePath))
                {
                    string candidate = System.IO.Path.Combine(System.IO.Path.GetDirectoryName(_cfg.GameExePath), "xbs_splash.png");
                    if (File.Exists(candidate)) splash = candidate;
                }
                if (splash == null)
                {
                    string beside = System.IO.Path.Combine(_engineDir, "xbs_splash.png");
                    if (File.Exists(beside)) splash = beside;
                }
                if (splash != null)
                {
                    var bmp = new BitmapImage();
                    bmp.BeginInit();
                    bmp.CacheOption = BitmapCacheOption.OnLoad;
                    bmp.UriSource = new Uri(splash, UriKind.Absolute);
                    bmp.EndInit();
                    bmp.Freeze();
                    _heroImage.Source = bmp;
                }
            }
            catch { }
        }

        private void UpdatePathLabel()
        {
            if (!string.IsNullOrEmpty(_cfg.GameExePath) && File.Exists(_cfg.GameExePath))
            {
                _gamePathLabel.Text = "Pasta do jogo: " + System.IO.Path.GetDirectoryName(_cfg.GameExePath);
                _gamePathLabel.Foreground = BrushHex("#9FB0C8");
            }
            else
            {
                _gamePathLabel.Text = "Jogo não configurado — clique em ASSISTENTE DE SETUP ou CONFIG.";
                _gamePathLabel.Foreground = BrushHex("#FBBF24");
            }
        }

        private bool IsDlssInstalled()
        {
            string[] paths = new[]
            {
                System.IO.Path.Combine(LauncherConfig.VictoryHome, "nvidia-sdk", "Streamline", "bin", "x64", "sl.interposer.dll"),
                System.IO.Path.Combine(_engineDir, "nvidia-sdk", "Streamline", "bin", "x64", "sl.interposer.dll"),
                System.IO.Path.Combine(_engineDir, "sl.interposer.dll")
            };
            return paths.Any(File.Exists);
        }

        private bool IsFsrInstalled()
        {
            string[] paths = new[]
            {
                System.IO.Path.Combine(LauncherConfig.VictoryHome, "fidelityfx", "amd_fidelityfx_framegeneration_dx12.dll"),
                System.IO.Path.Combine(_engineDir, "fidelityfx", "amd_fidelityfx_framegeneration_dx12.dll"),
                System.IO.Path.Combine(_engineDir, "amd_fidelityfx_framegeneration_dx12.dll")
            };
            return paths.Any(File.Exists);
        }

        private int CountCachedShaders()
        {
            try
            {
                string dir = System.IO.Path.Combine(LauncherConfig.VictoryHome, "cache", "shaders");
                if (!Directory.Exists(dir)) return 0;
                return Directory.EnumerateFiles(dir, "*", SearchOption.AllDirectories).Count();
            }
            catch { return 0; }
        }

        private void RefreshReadinessCards()
        {
            bool dlss = IsDlssInstalled();
            bool fsr = IsFsrInstalled();
            bool needsFsr = _hwReport != null && _hwReport.NeedsFsr3;

            if (!dlss)
            {
                _cardDlssVal.Text = "DLSS não instalado";
                _cardDlssVal.Foreground = BrushHex("#FBBF24");
                ((TextBlock)_dlssInstallBtn.Content).Text = "BAIXAR DLSS SDK";
                _dlssInstallBtn.Visibility = Visibility.Visible;
            }
            else if (needsFsr && !fsr)
            {
                _cardDlssVal.Text = "DLSS ✓ · FSR 3 FG faltando (RTX 20/30)";
                _cardDlssVal.Foreground = BrushHex("#FBBF24");
                ((TextBlock)_dlssInstallBtn.Content).Text = "BAIXAR FSR 3 FG";
                _dlssInstallBtn.Visibility = Visibility.Visible;
            }
            else if (needsFsr && fsr)
            {
                _cardDlssVal.Text = "DLSS + FSR 3 FG Ativo ✓";
                _cardDlssVal.Foreground = BrushHex("#34D399");
                _dlssInstallBtn.Visibility = Visibility.Collapsed;
            }
            else
            {
                _cardDlssVal.Text = "Instalado e Ativo ✓";
                _cardDlssVal.Foreground = BrushHex("#34D399");
                _dlssInstallBtn.Visibility = Visibility.Collapsed;
            }

            int shaders = CountCachedShaders();
            double freeGb = DiskSpaceHelper.FreeCacheDriveGb();
            double usedGb = DiskSpaceHelper.CacheUsedGb();
            string drv = DiskSpaceHelper.CacheDriveLetter();
            string diskSuffix = string.Format("\nCache: {0:0.0} GB · {1} {2:0.0} GB livres", usedGb, drv, freeGb);

            if (_cfg.WarmupCompleted || shaders > 500)
            {
                _cardWarmVal.Text = (shaders > 0
                    ? string.Format("Pronto ({0:N0} shaders) ✓", shaders)
                    : "Warm-Up Concluído ✓") + diskSuffix;
                _cardWarmVal.Foreground = BrushHex("#34D399");
            }
            else if (shaders > 0)
            {
                _cardWarmVal.Text = string.Format("Parcial ({0:N0} em cache)", shaders) + diskSuffix;
                _cardWarmVal.Foreground = BrushHex("#38BDF8");
            }
            else
            {
                _cardWarmVal.Text = "Rápido ~2GB · Compl. ~10GB" + diskSuffix;
                _cardWarmVal.Foreground = BrushHex("#F472B6");
            }
        }

        private void DetectHardwareAsync()
        {
            var report = HardwareAnalyzer.Analyze();
            _hwReport = report;
            Dispatcher.BeginInvoke(new Action(() =>
            {
                _cardGpuVal.Text = string.Format("{0}\n~{1:0} GB VRAM · {2}", report.GpuName, report.VramGb, report.FgAdvice);
                _cardCpuVal.Text = string.Format("{0}\n{1:0} GB RAM · {2} Threads", report.CpuName, report.RamGb, report.Threads);
                UpdateHardwareRecommendationUi();
                RefreshReadinessCards();
            }));
        }

        private string AutoDetectGameExe()
        {
            const string target = "game_scarlett_master.exe";
            var candidates = new List<string>
            {
                System.IO.Path.Combine(_engineDir, target),
                System.IO.Path.Combine(_engineDir, "GTA6-XBOX", target),
                System.IO.Path.Combine(_engineDir, "..", target),
                System.IO.Path.Combine(_engineDir, "..", "GTA6-XBOX", target),
                System.IO.Path.Combine(_engineDir, "..", "GTA6", target),
                System.IO.Path.Combine(_engineDir, "..", "GTAVI", target),
            };

            string desktop = Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory);
            string[] commonSubdirs = new[] { "GTOMG\\GTA6-XBOX", "GTA6-XBOX", "GTA6", "GTAVI", "Americas", "Games\\GTA6-XBOX", "Games\\GTA6", "XboxGames\\GTA6" };
            foreach (var sub in commonSubdirs)
            {
                candidates.Add(System.IO.Path.Combine(desktop, sub, target));
            }

            foreach (var drive in DriveInfo.GetDrives().Where(d => d.IsReady && d.DriveType == DriveType.Fixed))
            {
                string root = drive.RootDirectory.FullName;
                foreach (var sub in commonSubdirs)
                {
                    candidates.Add(System.IO.Path.Combine(root, sub, target));
                }
            }

            foreach (var c in candidates)
            {
                try
                {
                    string full = System.IO.Path.GetFullPath(c);
                    if (File.Exists(full)) return full;
                }
                catch { }
            }

            try
            {
                var parentDir = Directory.GetParent(_engineDir);
                string parent = parentDir != null ? parentDir.FullName : null;
                if (!string.IsNullOrEmpty(parent) && Directory.Exists(parent))
                {
                    foreach (var d in Directory.EnumerateDirectories(parent))
                    {
                        string f = System.IO.Path.Combine(d, target);
                        if (File.Exists(f)) return f;
                    }
                }
            }
            catch { }

            return "";
        }

        private static string BrowseForGameExe()
        {
            var dlg = new OpenFileDialog
            {
                Title = "Selecione game_scarlett_master.exe",
                Filter = "GTA VI Scarlett (game_scarlett_master.exe)|game_scarlett_master.exe|Executáveis (*.exe)|*.exe",
                CheckFileExists = true
            };
            return dlg.ShowDialog() == true ? dlg.FileName : "";
        }

        private void WriteVictorySettings(PresetSpec p)
        {
            if (p == null || p.IsCustom)
            {
                UpdateVictorySettingKeys();
                return;
            }
            try
            {
                Directory.CreateDirectory(LauncherConfig.VictoryHome);
                var sb = new StringBuilder();
                sb.AppendLine("# Saved by GTA6-XUMA Launcher (Engine 29.05 + XUMA Stage 8).");
                sb.AppendLine("VICTORY_MENU_CONSOLE=" + p.ConsoleProfile);
                sb.AppendLine("VICTORY_MENU_RES=" + p.SeriesXRes);
                sb.AppendLine("VICTORY_MENU_S_RES=" + p.SeriesSRes);
                sb.AppendLine("VICTORY_MENU_DLSS=" + p.DlssMode);
                sb.AppendLine("VICTORY_MENU_FRAMEGEN=" + p.FrameGen);
                sb.AppendLine("VICTORY_MENU_FG_TYPE=auto");
                sb.AppendLine("VICTORY_MENU_FPS=1000");
                sb.AppendLine("VICTORY_LEVELS_ON_DEMAND=0");
                sb.AppendLine("VICTORY_LEVELS_MIN_KB=");
                sb.AppendLine("VICTORY_ALIAS_TARGETS=");
                sb.AppendLine("VICTORY_GPU_DETILE=1");
                sb.AppendLine("VICTORY_POOL_SMALL=1");
                sb.AppendLine("VICTORY_FORCE_AF16=0");
                sb.AppendLine("VICTORY_WAVE_FOLDED=");
                sb.AppendLine("VICTORY_BVH_MISS=1");
                sb.AppendLine("VICTORY_NAN_SCRUB=1");
                sb.AppendLine("VICTORY_TEXSPK_PASS_MS=" + p.TexPassMs);
                sb.AppendLine("VICTORY_CPU_PROFILE=auto");
                sb.AppendLine("VICTORY_XAMC=" + (string.IsNullOrWhiteSpace(_cfg.XumaAmcMode) ? "auto" : _cfg.XumaAmcMode));
                sb.AppendLine("VICTORY_TEXTURE_STAGE_MS=" + p.TexStageMs);
                sb.AppendLine("VICTORY_TEXTURE_CATCHUP=" + p.TexCatchup);
                sb.AppendLine("VICTORY_SLOT_EVICT_PERCENT=" + p.EvictPct);
                sb.AppendLine("VICTORY_SLOT_EVICT_LOW_PERCENT=" + p.EvictLowPct);
                sb.AppendLine("VICTORY_SAMPLED_EVICT=auto");
                sb.AppendLine("VICTORY_RESIDENCY_HIGH=");
                sb.AppendLine("VICTORY_RESIDENT_LATER=1");
                sb.AppendLine("VICTORY_ALLOCATOR_TRIM=1");
                sb.AppendLine("VICTORY_CARD_BUFFERS_MB=" + (p.Id == "series-s-720-12g-16g" ? "3584" : ((p.Id == "series-s-720-quality" || p.Id == "series-s-720-16gb") ? "768" : "")));
                sb.AppendLine("VICTORY_TEXTURE_ROOM_PERCENT=" + p.RoomPct);
                sb.AppendLine("VICTORY_TEXTURE_NO_WAIT=1");
                sb.AppendLine("VICTORY_STREAMLINE_PRESENT=1");
                sb.AppendLine("VICTORY_AMBIENT=0.8");
                sb.AppendLine("VICTORY_AMBIENT_SPECULAR=");
                sb.AppendLine("VICTORY_AMBIENT_AIR=1");
                sb.AppendLine("VICTORY_AMBIENT_ONCE=1");
                sb.AppendLine("VICTORY_AMBIENT_CHROMA_SCRUB=1");
                sb.AppendLine("VICTORY_VRS=" + (p.VrsMode ?? ""));
                sb.AppendLine("VICTORY_MOTION_BLUR=");
                sb.AppendLine("VICTORY_SHADOW_MAX=" + (p.ShadowMax ?? ""));
                sb.AppendLine("VICTORY_SMALL_CULL=" + (p.SmallCull ?? ""));
                sb.AppendLine("VICTORY_LOD_SCALE=" + (p.LodScale ?? ""));
                sb.AppendLine("VICTORY_VEHICLE_LOD_BIAS=");
                sb.AppendLine("VICTORY_NARROW_BARRIERS=");
                sb.AppendLine("VICTORY_QUIET_WAITS=" + (p.QuietWaits ?? ""));
                sb.AppendLine("VICTORY_EARLY_DEPTH=1");
                sb.AppendLine("VICTORY_LEAVE_OUT=02384a60fda6f2d0,731a39171b568298");
                sb.AppendLine("VICTORY_WATER_LIGHT=");
                sb.AppendLine("VICTORY_BVH_BUILDER=");
                sb.AppendLine("VICTORY_RT_SKIP_DEAD=trace");
                sb.AppendLine("VICTORY_RT_SKIP_GATHER_COPY=");
                sb.AppendLine("VICTORY_BVH_NO_HIT=");
                sb.AppendLine("VICTORY_RELAY=2");
                sb.AppendLine("VICTORY_RELAY_COPY=1");
                sb.AppendLine("VICTORY_LATE_WAIT_LISTS=384");
                sb.AppendLine("VICTORY_SUBMIT_FRAMES=2");
                sb.AppendLine("VICTORY_SUBMIT_DEPTH=96");
                sb.AppendLine("VICTORY_SWEEP_AHEAD=1");
                sb.AppendLine("VICTORY_ASYNC_QUEUE=plan");
                sb.AppendLine("VICTORY_SUBMIT_SPLIT=1");
                sb.AppendLine("VICTORY_OFF_LINE=1");
                sb.AppendLine("VICTORY_ASK_FIRST=1");
                sb.AppendLine("VICTORY_HEAP_SYNC_FIRST=1");
                sb.AppendLine("VICTORY_LARGE_TEXTURE_FIRST=1");
                sb.AppendLine("VICTORY_GPU_PROFILE=");
                sb.AppendLine("VICTORY_CARD_STEPS=2");
                sb.AppendLine("VICTORY_INDIRECT_BATCH=2");
                sb.AppendLine("VICTORY_SHADER_OPT=");
                sb.AppendLine("VICTORY_WINDOW_KB=1024");
                sb.AppendLine("VICTORY_WINDOW_TAILS=1");
                sb.AppendLine("VICTORY_INPLACE=");
                sb.AppendLine("VICTORY_CARD_BUFFERS_MIN_KB=64");
                sb.AppendLine("VICTORY_CARD_CPU_HEAP=1");
                sb.AppendLine("VICTORY_PASSES_HOT=1");
                sb.AppendLine("VICTORY_STORE_BESIDE=1");
                sb.AppendLine("VICTORY_GUARD_HOT=50");
                sb.AppendLine("VICTORY_FAULT_UNLOCKED=1");
                sb.AppendLine("VICTORY_HELPER_PRIORITY=1");
                sb.AppendLine("VICTORY_WC_NO_BACK=1");
                sb.AppendLine("VICTORY_WC_NO_BACK_MIN_KB=1024");
                sb.AppendLine("VICTORY_PLANE_SAME=1");
                sb.AppendLine("VICTORY_COMMIT_FLOOR_MB=2048");
                sb.AppendLine("VICTORY_PIPELINE_WAIT_MS=120");
                sb.AppendLine("VICTORY_WC_BAR=1");
                sb.AppendLine("VICTORY_SOFT_VIEWS=copies");
                sb.AppendLine("VICTORY_PORT_CONSTANTS=0");
                sb.AppendLine("VICTORY_CONTROLS=" + LauncherConfig.NormalizeChoice(_cfg.ControlsMode));
                sb.AppendLine("VICTORY_PROMPTS=" + LauncherConfig.NormalizeChoice(_cfg.PromptsLayout));
                sb.AppendLine("VICTORY_LOCALE=" + LocaleHelper.NormalizeLocale(_cfg.GameLocale));
                sb.AppendLine("VICTORY_FPS_LINE=1");
                sb.AppendLine("VICTORY_PANEL=0");
                File.WriteAllText(LauncherConfig.VictorySettingsPath, sb.ToString(), Encoding.UTF8);
            }
            catch { }
        }

        private void UpdateVictorySettingKeys()
        {
            try
            {
                if (!File.Exists(LauncherConfig.VictorySettingsPath))
                {
                    WriteVictorySettings(PresetSpec.ById(_cfg.PresetId));
                    return;
                }
                var lines = File.ReadAllLines(LauncherConfig.VictorySettingsPath).ToList();
                bool setCtrl = false;
                bool setPrompts = false;
                bool setLocale = false;
                bool setSampledEvict = false;
                bool setCardBuf = false;
                bool setCommitFloor = false;
                bool setPipeWait = false;
                int roomIdx = -1, evictIdx = -1, evictLowIdx = -1;
                int roomVal = -1, evictVal = -1;
                string ctrlVal = LauncherConfig.NormalizeChoice(_cfg.ControlsMode);
                string promptsVal = LauncherConfig.NormalizeChoice(_cfg.PromptsLayout);
                string localeVal = LocaleHelper.NormalizeLocale(_cfg.GameLocale);

                bool isRtx50 = _hwReport != null && _hwReport.GpuName != null &&
                    _hwReport.GpuName.ToUpperInvariant().IndexOf("RTX 50", StringComparison.Ordinal) >= 0;

                for (int i = 0; i < lines.Count; i++)
                {
                    string t = lines[i].TrimStart();
                    if (t.StartsWith("VICTORY_CONTROLS=", StringComparison.OrdinalIgnoreCase))
                    {
                        lines[i] = "VICTORY_CONTROLS=" + ctrlVal;
                        setCtrl = true;
                    }
                    else if (t.StartsWith("VICTORY_PROMPTS=", StringComparison.OrdinalIgnoreCase))
                    {
                        lines[i] = "VICTORY_PROMPTS=" + promptsVal;
                        setPrompts = true;
                    }
                    else if (t.StartsWith("VICTORY_LOCALE=", StringComparison.OrdinalIgnoreCase))
                    {
                        lines[i] = "VICTORY_LOCALE=" + localeVal;
                        setLocale = true;
                    }
                    else if (t.StartsWith("VICTORY_SAMPLED_EVICT=", StringComparison.OrdinalIgnoreCase))
                    {
                        setSampledEvict = true;
                    }
                    else if (t.StartsWith("VICTORY_TEXTURE_ROOM_PERCENT=", StringComparison.OrdinalIgnoreCase))
                    {
                        roomIdx = i;
                        int.TryParse(t.Substring("VICTORY_TEXTURE_ROOM_PERCENT=".Length).Trim(), out roomVal);
                    }
                    else if (t.StartsWith("VICTORY_SLOT_EVICT_PERCENT=", StringComparison.OrdinalIgnoreCase))
                    {
                        evictIdx = i;
                        int.TryParse(t.Substring("VICTORY_SLOT_EVICT_PERCENT=".Length).Trim(), out evictVal);
                    }
                    else if (t.StartsWith("VICTORY_SLOT_EVICT_LOW_PERCENT=", StringComparison.OrdinalIgnoreCase))
                    {
                        evictLowIdx = i;
                    }
                    else if (t.StartsWith("VICTORY_CARD_BUFFERS_MIN_KB=", StringComparison.OrdinalIgnoreCase))
                    {
                        setCardBuf = true;
                    }
                    else if (t.StartsWith("VICTORY_COMMIT_FLOOR_MB=", StringComparison.OrdinalIgnoreCase))
                    {
                        setCommitFloor = true;
                    }
                    else if (t.StartsWith("VICTORY_PIPELINE_WAIT_MS=", StringComparison.OrdinalIgnoreCase))
                    {
                        setPipeWait = true;
                    }
                    else if (string.Equals(t, "VICTORY_MENU_S_RES=626", StringComparison.OrdinalIgnoreCase) ||
                             string.Equals(t, "VICTORY_MENU_S_RES=540", StringComparison.OrdinalIgnoreCase))
                    {
                        lines[i] = "VICTORY_MENU_S_RES=720";
                    }
                    else if (string.Equals(t, "VICTORY_INPLACE=1", StringComparison.OrdinalIgnoreCase))
                    {
                        // Prevents 4-6 GB pinned RAM commit spikes that trigger 29.01 compilemem OOM/2 FPS stall
                        lines[i] = "VICTORY_INPLACE=";
                    }
                    else if (string.Equals(t, "VICTORY_QUIET_WAITS=1", StringComparison.OrdinalIgnoreCase))
                    {
                        // v2.7.1 hotfix: QUIET_WAITS=1 caused black screen on boot/menus; clear legacy v2.7.0 setting
                        lines[i] = "VICTORY_QUIET_WAITS=";
                    }
                    else if (!string.Equals(_cfg.PresetId, "custom", StringComparison.OrdinalIgnoreCase) &&
                             (string.Equals(t, "VICTORY_VRS=2x1", StringComparison.OrdinalIgnoreCase) ||
                              string.Equals(t, "VICTORY_SHADOW_MAX=1024", StringComparison.OrdinalIgnoreCase) ||
                              string.Equals(t, "VICTORY_SMALL_CULL=2.0", StringComparison.OrdinalIgnoreCase) ||
                              string.Equals(t, "VICTORY_LOD_SCALE=0.65", StringComparison.OrdinalIgnoreCase)))
                    {
                        // v2.8.1+: keep full visual fidelity (hair/railings/UI) on standard presets;
                        // 2048 shadows stay enabled on 8 GB presets (4x less VRAM than 4096 with crisp edges).
                        int eqIdx = lines[i].IndexOf('=');
                        if (eqIdx > 0) lines[i] = lines[i].Substring(0, eqIdx + 1);
                    }
                    else if (!isRtx50 &&
                             (string.Equals(t, "VICTORY_MENU_FRAMEGEN=3", StringComparison.OrdinalIgnoreCase) ||
                              string.Equals(t, "VICTORY_MENU_FRAMEGEN=4", StringComparison.OrdinalIgnoreCase) ||
                              string.Equals(t, "VICTORY_MENU_FRAMEGEN=5", StringComparison.OrdinalIgnoreCase) ||
                              string.Equals(t, "VICTORY_MENU_FRAMEGEN=6", StringComparison.OrdinalIgnoreCase)))
                    {
                        lines[i] = "VICTORY_MENU_FRAMEGEN=2";
                    }
                }
                // Auto-repair legacy EVICT >= ROOM deadlock (prevented SLOT_EVICT from ever freeing VRAM!)
                if (roomIdx >= 0 && evictIdx >= 0 && roomVal >= 65 && evictVal >= roomVal)
                {
                    int fixedEvict = Math.Max(60, roomVal - 6);
                    int fixedLow = Math.Max(52, fixedEvict - 8);
                    lines[evictIdx] = "VICTORY_SLOT_EVICT_PERCENT=" + fixedEvict;
                    if (evictLowIdx >= 0)
                        lines[evictLowIdx] = "VICTORY_SLOT_EVICT_LOW_PERCENT=" + fixedLow;
                    else
                        lines.Add("VICTORY_SLOT_EVICT_LOW_PERCENT=" + fixedLow);
                }
                // XUMA managed keys: enforced on every Play for standard presets, because a Play
                // only merges keys into the existing file (WriteVictorySettings runs on preset change).
                if (!string.Equals(_cfg.PresetId, "custom", StringComparison.OrdinalIgnoreCase))
                {
                    var enforced = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase)
                    {
                        { "VICTORY_ALIAS_TARGETS", "" },      // aliasing corrupted glass/transparency targets
                        { "VICTORY_AMBIENT_SPECULAR", "" },   // synthetic specular produced green noise on glass
                        { "VICTORY_GPU_DETILE", "1" },
                        { "VICTORY_PLANE_SAME", "1" },
                        { "VICTORY_STORE_BESIDE", "1" },
                        { "VICTORY_GUARD_HOT", "50" },
                        { "VICTORY_FAULT_UNLOCKED", "1" },
                        { "VICTORY_HELPER_PRIORITY", "1" },
                        { "VICTORY_WC_NO_BACK", "1" },
                        { "VICTORY_WC_NO_BACK_MIN_KB", "1024" },
                        { "VICTORY_WC_BAR", "1" },
                        { "VICTORY_SOFT_VIEWS", "copies" },
                        { "VICTORY_NAN_SCRUB", "1" },
                        { "VICTORY_POOL_SMALL", "1" },
                        { "VICTORY_AMBIENT_AIR", "1" },
                        { "VICTORY_AMBIENT_ONCE", "1" },
                        { "VICTORY_AMBIENT_CHROMA_SCRUB", "1" },
                        { "VICTORY_CARD_BUFFERS_MB", "768" },
                        { "VICTORY_CARD_BUFFERS_MIN_KB", "64" },
                        { "VICTORY_CARD_CPU_HEAP", "1" },
                        { "VICTORY_LEVELS_ON_DEMAND", "0" },
                        { "VICTORY_LEVELS_MIN_KB", "" },
                        { "VICTORY_RESIDENCY_HIGH", "" },
                        { "VICTORY_RESIDENT_LATER", "1" },
                        { "VICTORY_LATE_WAIT_LISTS", "384" },
                        { "VICTORY_SUBMIT_FRAMES", "2" },
                        { "VICTORY_SUBMIT_DEPTH", "96" },
                        { "VICTORY_SWEEP_AHEAD", "1" },
                        { "VICTORY_MENU_DLSS", "quality" },
                        { "VICTORY_SLOT_EVICT_PERCENT", "74" },
                        { "VICTORY_SLOT_EVICT_LOW_PERCENT", "64" },
                        { "VICTORY_TEXTURE_ROOM_PERCENT", "80" },
                        { "VICTORY_PASSES_HOT", "1" },
                        { "VICTORY_MAX_TEX_DIM", "2048" },
                        { "VICTORY_FORCE_AF16", "0" },
                        { "VICTORY_RELAY_COPY", "1" },
                        { "VICTORY_ASYNC_QUEUE", "plan" },
                        { "VICTORY_NARROW_BARRIERS", "" },
                        { "VICTORY_QUIET_WAITS", "" },
                        { "VICTORY_SHADER_OPT", "" },
                        { "VICTORY_SUBMIT_SPLIT", "1" },
                        { "VICTORY_OFF_LINE", "1" },
                        { "VICTORY_ASK_FIRST", "1" },
                        { "VICTORY_HEAP_SYNC_FIRST", "1" },
                        { "VICTORY_LARGE_TEXTURE_FIRST", "1" },
                        { "VICTORY_GPU_PROFILE", "" },
                        { "VICTORY_WATER_LIGHT", "" },
                        { "VICTORY_RT_SKIP_DEAD", "trace" },
                        { "VICTORY_RT_SKIP_GATHER_COPY", "" },
                        { "VICTORY_BVH_NO_HIT", "" },
                        { "VICTORY_PORT_CONSTANTS", "0" },
                    };
                    if (string.Equals(PresetSpec.ById(_cfg.PresetId).ConsoleProfile, "series-s", StringComparison.OrdinalIgnoreCase))
                    {
                        enforced["VICTORY_MENU_DLSS"] = "quality";
                        enforced["VICTORY_VRS"] = "";
                        enforced["VICTORY_SHADOW_MAX"] = "";
                        enforced["VICTORY_SMALL_CULL"] = "";
                        enforced["VICTORY_LOD_SCALE"] = "";
                        enforced["VICTORY_VEHICLE_LOD_BIAS"] = "";
                    }
                    var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                    for (int i = 0; i < lines.Count; i++)
                    {
                        string t = lines[i].Trim();
                        int eq = t.IndexOf('=');
                        if (eq <= 0) continue;
                        string key = t.Substring(0, eq);
                        string val;
                        if (enforced.TryGetValue(key, out val))
                        {
                            lines[i] = key + "=" + val;
                            seen.Add(key);
                        }
                        else if (string.Equals(key, "VICTORY_MEMORY_MAP", StringComparison.OrdinalIgnoreCase))
                        {
                            lines[i] = "VICTORY_MEMORY_MAP=";
                        }
                    }
                    foreach (var kv in enforced)
                        if (!seen.Contains(kv.Key)) lines.Add(kv.Key + "=" + kv.Value);
                }
                if (!setCtrl) lines.Add("VICTORY_CONTROLS=" + ctrlVal);
                if (!setPrompts) lines.Add("VICTORY_PROMPTS=" + promptsVal);
                if (!setLocale) lines.Add("VICTORY_LOCALE=" + localeVal);
                if (!setSampledEvict) lines.Add("VICTORY_SAMPLED_EVICT=auto");
                if (!setCardBuf) lines.Add("VICTORY_CARD_BUFFERS_MIN_KB=64");
                if (!setCommitFloor) lines.Add("VICTORY_COMMIT_FLOOR_MB=2048");
                if (!setPipeWait) lines.Add("VICTORY_PIPELINE_WAIT_MS=120");
                File.WriteAllLines(LauncherConfig.VictorySettingsPath, lines, Encoding.UTF8);
            }
            catch { }
        }

        private async Task DownloadDlssAsync()
        {
            if (_isWarming || _isRunningGame || _isUpdating || _isDownloadingSdk)
            {
                MessageBox.Show(
                    LocaleHelper.T(
                        "Aguarde o término do Warm-Up ou da operação atual antes de baixar o SDK (DLSS / FSR 3).",
                        "Please wait for Warm-Up or the current operation to finish before downloading the SDK (DLSS / FSR 3).",
                        "Espera a que termine el Warm-Up o la operación actual antes de descargar el SDK (DLSS / FSR 3)."),
                    "GTA6-XUMA", MessageBoxButton.OK, MessageBoxImage.Information);
                return;
            }
            if (!File.Exists(_victoryExe))
            {
                MessageBox.Show("Arquivo xuma-runtime.exe não encontrado na pasta do launcher.", "GTA6-XUMA", MessageBoxButton.OK, MessageBoxImage.Error);
                return;
            }
            bool installFsrOnly = IsDlssInstalled() && _hwReport != null && _hwReport.NeedsFsr3 && !IsFsrInstalled();
            string subCmd = installFsrOnly ? "get-fsr" : "get-dlss";
            string title = installFsrOnly
                ? "Baixando AMD FSR 3 Frame Generation SDK (RTX 20/30)..."
                : "Baixando NVIDIA DLSS / Frame Generation SDK...";
            string sub = installFsrOnly
                ? "Conectando ao pacote oficial do AMD FidelityFX FSR 3..."
                : "Conectando ao repositório oficial da NVIDIA...";
            _isDownloadingSdk = true;
            SetButtonsEnabled(false);
            ShowProgress(title, sub, true, true);
            try
            {
                var psi = new ProcessStartInfo
                {
                    FileName = _victoryExe,
                    Arguments = subCmd,
                    WorkingDirectory = System.IO.Path.GetDirectoryName(_victoryExe),
                    UseShellExecute = false,
                    CreateNoWindow = true,
                    RedirectStandardOutput = true,
                    RedirectStandardError = true
                };
                var proc = Process.Start(psi);
                _activeProcess = proc;
                proc.OutputDataReceived += (s, e) =>
                {
                    if (!string.IsNullOrWhiteSpace(e.Data))
                        Dispatcher.BeginInvoke(new Action(() => _statusSub.Text = e.Data.Trim()));
                };
                proc.BeginOutputReadLine();
                await Task.Run(() => proc.WaitForExit());
                _activeProcess = null;
            }
            catch (Exception ex)
            {
                MessageBox.Show("Erro ao baixar SDK (" + subCmd + "): " + ex.Message, "GTA6-XUMA", MessageBoxButton.OK, MessageBoxImage.Error);
            }
            finally
            {
                _activeProcess = null;
                _isDownloadingSdk = false;
                SetButtonsEnabled(true);
                HideProgress();
                RefreshReadinessCards();
                UpdateWizardDlssUi();
            }
        }

        private async Task RunWarmupAsync(bool fullPreload, bool launchAfter)
        {
            if (_isWarming || _isRunningGame || _isUpdating || _isDownloadingSdk) return;
            if (string.IsNullOrEmpty(_cfg.GameExePath) || !File.Exists(_cfg.GameExePath))
            {
                OpenWizard(0);
                return;
            }
            if (!File.Exists(_victoryExe))
            {
                MessageBox.Show("Engine xuma-runtime.exe não encontrado ao lado do launcher.", "GTA6-XUMA", MessageBoxButton.OK, MessageBoxImage.Error);
                return;
            }

            double neededGb = fullPreload ? AppMeta.WarmupFullRequiredGb : AppMeta.WarmupQuickRequiredGb;
            double freeGb = DiskSpaceHelper.FreeCacheDriveGb();
            string drv = DiskSpaceHelper.CacheDriveLetter();
            if (freeGb > 0 && freeGb < neededGb)
            {
                string modeLabel = fullPreload ? "Warm-Up Completo" : "Warm-Up Rápido";
                var ans = MessageBox.Show(
                    string.Format("Atenção — Espaço livre baixo no disco {0}!\n\nO {1} recomenda pelo menos {2:0} GB livres (para shaders DXIL + cache de pipelines + driver Direct3D 12).\nVocê tem atualmente {3:0.0} GB livres em {0}.\n\nDeseja continuar mesmo assim?",
                        drv, modeLabel, neededGb, freeGb),
                    "GTA6-XUMA — Espaço em Disco", MessageBoxButton.YesNo, MessageBoxImage.Warning);
                if (ans != MessageBoxResult.Yes) return;
            }

            _isWarming = true;
            SetButtonsEnabled(false);
            string gameDir = System.IO.Path.GetDirectoryName(_cfg.GameExePath);
            string earlyFile = System.IO.Path.Combine(LauncherConfig.VictoryHome, "cache", "pipelines", "early-pipelines.txt");
            bool hasEarly = File.Exists(earlyFile);

            string args;
            string title;
            string sub;
            if (fullPreload)
            {
                args = "preload \"" + gameDir + "\"";
                title = "Pré-Inicializador Completo (Todos os Shaders & Pipelines)";
                sub = "Compilando todos os pipelines do jogo (pode cancelar a qualquer momento — o progresso fica salvo)...";
            }
            else if (hasEarly)
            {
                args = "warm --used";
                title = "Warm-Up Rápido (Pipelines Essenciais de Carregamento)";
                sub = "Compilando apenas os pipelines usados no carregamento e início do jogo (~1-2 min)...";
            }
            else
            {
                args = "shaders --warm all \"" + gameDir + "\"";
                title = "Warm-Up Rápido (Tradução Inicial de Shaders — 45s)";
                sub = "Pré-aquecendo os primeiros shaders RDNA2 -> Direct3D 12 para eliminar engasgos iniciais...";
            }

            ShowProgress(title, sub, true, true);

            try
            {
                var psi = new ProcessStartInfo
                {
                    FileName = _victoryExe,
                    Arguments = args,
                    WorkingDirectory = System.IO.Path.GetDirectoryName(_victoryExe),
                    UseShellExecute = false,
                    CreateNoWindow = true,
                    RedirectStandardOutput = true,
                    RedirectStandardError = true,
                    RedirectStandardInput = true
                };
                psi.EnvironmentVariables["VICTORY_EARLY_DEPTH"] = "1";
                if (!fullPreload && !hasEarly)
                {
                    psi.EnvironmentVariables["VICTORY_WARM_SECONDS"] = "45";
                }

                var proc = Process.Start(psi);
                _activeProcess = proc;
                try { proc.StandardInput.Close(); } catch { }

                var reShaders = new Regex(@"warm-up\s+(\d+)\s+shaders", RegexOptions.IgnoreCase);
                var reOf = new Regex(@"(\d+)\s+of\s+(\d+)", RegexOptions.IgnoreCase);

                DataReceivedEventHandler handler = (s, e) =>
                {
                    if (string.IsNullOrWhiteSpace(e.Data)) return;
                    string line = e.Data.Trim();
                    Dispatcher.BeginInvoke(new Action(() =>
                    {
                        _statusSub.Text = line;
                        var mOf = reOf.Match(line);
                        if (mOf.Success)
                        {
                            double cur = double.Parse(mOf.Groups[1].Value);
                            double tot = Math.Max(1, double.Parse(mOf.Groups[2].Value));
                            _progressBar.IsIndeterminate = false;
                            _progressBar.Value = Math.Min(100, (cur / tot) * 100.0);
                            _statusTitle.Text = string.Format("{0} ({1:0}%)", fullPreload ? "Compilando pipelines" : "Warm-Up Rápido", _progressBar.Value);
                            return;
                        }
                        var mSh = reShaders.Match(line);
                        if (mSh.Success)
                        {
                            double cur = double.Parse(mSh.Groups[1].Value);
                            _progressBar.IsIndeterminate = false;
                            _progressBar.Value = Math.Min(98, (cur / 26000.0) * 100.0);
                            _statusTitle.Text = string.Format("Traduzindo shaders ({0:N0} processados)", cur);
                        }
                    }));
                };

                proc.OutputDataReceived += handler;
                proc.ErrorDataReceived += handler;
                proc.BeginOutputReadLine();
                proc.BeginErrorReadLine();

                await Task.Run(() => proc.WaitForExit());
                bool ok = proc.ExitCode == 0;
                _activeProcess = null;

                if (ok)
                {
                    _cfg.WarmupCompleted = true;
                    _cfg.Save();
                }
            }
            catch (Exception ex)
            {
                MessageBox.Show("Erro durante o Warm-Up: " + ex.Message, "GTA6-XUMA", MessageBoxButton.OK, MessageBoxImage.Error);
            }
            finally
            {
                _isWarming = false;
                HideProgress();
                SetButtonsEnabled(true);
                RefreshReadinessCards();
            }

            if (launchAfter)
            {
                await LaunchGameAsync();
            }
        }

        private async Task LaunchGameAsync()
        {
            if (_isWarming || _isRunningGame || _isUpdating || _isDownloadingSdk) return;
            if (string.IsNullOrEmpty(_cfg.GameExePath) || !File.Exists(_cfg.GameExePath))
            {
                OpenWizard(0);
                return;
            }
            if (!File.Exists(_victoryExe))
            {
                MessageBox.Show("Engine xuma-runtime.exe não encontrado em:\n" + _victoryExe, "GTA6-XUMA", MessageBoxButton.OK, MessageBoxImage.Error);
                return;
            }

            var preset = PresetSpec.ById(_cfg.PresetId);
            if (!File.Exists(LauncherConfig.VictorySettingsPath))
            {
                WriteVictorySettings(preset.IsCustom ? PresetSpec.ById(_hwReport.RecommendedPresetId) : preset);
            }
            else
            {
                UpdateVictorySettingKeys();
            }

            string tag = LauncherConfig.SanitizeGamertag(_cfg.PlayerName);
            string ctrlVal = LauncherConfig.NormalizeChoice(_cfg.ControlsMode);
            string promptsVal = LauncherConfig.NormalizeChoice(_cfg.PromptsLayout);
            string localeVal = LocaleHelper.NormalizeLocale(_cfg.GameLocale);

            var vmap = LauncherConfig.ReadVictorySettingsMap();
            string consoleProf = preset.IsCustom && vmap.ContainsKey("VICTORY_MENU_CONSOLE") ? vmap["VICTORY_MENU_CONSOLE"] : preset.ConsoleProfile;
            string seriesXRes = preset.IsCustom && vmap.ContainsKey("VICTORY_MENU_RES") ? vmap["VICTORY_MENU_RES"] : preset.SeriesXRes;
            string dlssMode = preset.IsCustom && vmap.ContainsKey("VICTORY_MENU_DLSS") ? vmap["VICTORY_MENU_DLSS"] : preset.DlssMode;
            string fgMode = preset.IsCustom && vmap.ContainsKey("VICTORY_MENU_FRAMEGEN") ? vmap["VICTORY_MENU_FRAMEGEN"] : preset.FrameGen;
            if (string.IsNullOrEmpty(dlssMode)) dlssMode = "quality";
            if (string.IsNullOrEmpty(fgMode)) fgMode = "2";

            var args = new StringBuilder();
            args.Append("play \"").Append(_cfg.GameExePath).Append("\" ");
            if (string.Equals(consoleProf, "series-s", StringComparison.OrdinalIgnoreCase)) args.Append("--series-s ");
            else args.Append("--res ").Append(string.IsNullOrEmpty(seriesXRes) ? "1080to1440" : seriesXRes).Append(' ');
            args.Append("--dlss ").Append(dlssMode).Append(' ');
            args.Append("--framegen ").Append(fgMode).Append(' ');
            args.Append("--set VICTORY_WARMUP_RESTART=0 ");
            args.Append("--set VICTORY_CONTROLS=").Append(ctrlVal).Append(' ');
            args.Append("--set VICTORY_PROMPTS=").Append(promptsVal).Append(' ');
            args.Append("--set VICTORY_LOCALE=").Append(localeVal).Append(' ');
            args.Append("--set VICTORY_XAMC=").Append(string.IsNullOrWhiteSpace(_cfg.XumaAmcMode) ? "auto" : _cfg.XumaAmcMode).Append(' ');
            args.Append("--set XUMA_BACKEND=").Append(string.IsNullOrWhiteSpace(_cfg.XumaBackend) ? "auto" : _cfg.XumaBackend).Append(' ');
            args.Append("--set \"VICTORY_GAMERTAG=").Append(tag).Append('"');

            _isRunningGame = true;
            SetButtonsEnabled(false);
            _playBtnText.Text = "●  EM EXECUÇÃO";
            ShowProgress("Iniciando GTA6-XUMA (" + tag + ")...", "Carregando XUMA Engine (Memória Adaptativa + " + (_cfg.XumaBackend ?? "auto").ToUpperInvariant() + " — pressione F1 para ajustes LIVE)...", true, false);

            try
            {
                var psi = new ProcessStartInfo
                {
                    FileName = _victoryExe,
                    Arguments = args.ToString(),
                    WorkingDirectory = System.IO.Path.GetDirectoryName(_victoryExe),
                    UseShellExecute = false,
                    CreateNoWindow = !_cfg.ShowDebugConsole,
                    WindowStyle = _cfg.ShowDebugConsole ? ProcessWindowStyle.Normal : ProcessWindowStyle.Hidden
                };
                if (!_cfg.ShowDebugConsole)
                {
                    psi.EnvironmentVariables["XUMA_HIDE_CONSOLE"] = "1";
                    psi.RedirectStandardInput = true;
                }

                var proc = Process.Start(psi);
                _activeProcess = proc;
                if (!_cfg.ShowDebugConsole)
                {
                    try { proc.StandardInput.Close(); } catch { }
                }

                await Task.Run(() => proc.WaitForExit());
                _activeProcess = null;
            }
            catch (Exception ex)
            {
                MessageBox.Show("Falha ao iniciar GTA6-XUMA:\n" + ex.Message, "GTA6-XUMA", MessageBoxButton.OK, MessageBoxImage.Error);
            }
            finally
            {
                _isRunningGame = false;
                _playBtnText.Text = "▶   JOGAR";
                HideProgress();
                SetButtonsEnabled(true);
                RefreshReadinessCards();
                SyncConfigFromVictorySettings();
                RefreshDetectedControllerAsync();
            }
        }

        private async Task CheckForUpdatesAsync(bool manual)
        {
            string repo = (_cfg.UpdateRepo ?? "").Trim();
            if (string.IsNullOrEmpty(repo))
            {
                if (manual)
                {
                    _setUpdateStatus.Text = "Informe o repositório GitHub (ex.: seu-usuario/GTA6-XUMA) em CONFIG para ativar atualizações automáticas.";
                    _setUpdateStatus.Foreground = BrushHex("#FBBF24");
                    OpenSettingsOverlay(false);
                }
                return;
            }

            if (manual)
            {
                _setUpdateStatus.Text = "Verificando GitHub (" + repo + ")...";
                _setUpdateStatus.Foreground = BrushHex("#38BDF8");
            }

            try
            {
                var info = await Task.Run(() => GitHubUpdater.CheckLatest(repo));
                if (info == null)
                {
                    if (manual)
                    {
                        _setUpdateStatus.Text = "Repositório inválido. Use o formato usuario/repositorio.";
                        _setUpdateStatus.Foreground = BrushHex("#F87171");
                    }
                    return;
                }
                if (info.IsNewer)
                {
                    _availableRelease = info;
                    _updateBannerTitle.Text = string.Format("🚀  NOVA VERSÃO DISPONÍVEL: {0}  (atual: v{1})", info.Tag, AppMeta.Version);
                    string firstLine = (info.Notes ?? "").Split(new[] { '\n', '\r' }, StringSplitOptions.RemoveEmptyEntries).FirstOrDefault() ?? "Atualização pronta para baixar (seus saves e configs são preservados).";
                    _updateBannerSub.Text = firstLine;
                    _updateBanner.Visibility = Visibility.Visible;
                    _setUpdateStatus.Text = string.Format("Nova versão encontrada: {0}! Clique em ATUALIZAR AGORA no topo do launcher.", info.Tag);
                    _setUpdateStatus.Foreground = BrushHex("#34D399");
                }
                else
                {
                    _updateBanner.Visibility = Visibility.Collapsed;
                    _setUpdateStatus.Text = string.Format("✓ Você já está na versão mais recente (v{0} · GitHub: {1}).", AppMeta.Version, string.IsNullOrEmpty(info.Tag) ? "ok" : info.Tag);
                    _setUpdateStatus.Foreground = BrushHex("#34D399");
                    if (manual)
                    {
                        MessageBox.Show("Você já está usando a versão mais recente do GTA6-XUMA (v" + AppMeta.Version + ")!", "GTA6-XUMA — Atualizador", MessageBoxButton.OK, MessageBoxImage.Information);
                    }
                }
            }
            catch (Exception ex)
            {
                if (manual)
                {
                    _setUpdateStatus.Text = "Falha ao verificar atualizações: " + ex.Message;
                    _setUpdateStatus.Foreground = BrushHex("#F87171");
                    MessageBox.Show("Não foi possível consultar o GitHub:\n" + ex.Message, "GTA6-XUMA — Atualizador", MessageBoxButton.OK, MessageBoxImage.Warning);
                }
            }
        }

        private async Task ApplyUpdateAsync()
        {
            if (_isWarming || _isRunningGame || _isUpdating || _isDownloadingSdk || _availableRelease == null) return;
            if (string.IsNullOrEmpty(_availableRelease.ZipUrl))
            {
                if (!string.IsNullOrEmpty(_availableRelease.HtmlUrl))
                {
                    Process.Start(_availableRelease.HtmlUrl);
                }
                return;
            }

            _isUpdating = true;
            SetButtonsEnabled(false);
            _updateNowBtn.IsEnabled = false;
            ShowProgress("Baixando atualização " + _availableRelease.Tag + "...", _availableRelease.ZipUrl, false, false);

            string tempRoot = System.IO.Path.Combine(System.IO.Path.GetTempPath(), "gta6-xuma-update-" + Guid.NewGuid().ToString("N").Substring(0, 8));
            string zipPath = System.IO.Path.Combine(tempRoot, "release.zip");
            string extractDir = System.IO.Path.Combine(tempRoot, "files");

            try
            {
                Directory.CreateDirectory(tempRoot);
                ServicePointManager.SecurityProtocol = (SecurityProtocolType)3072 | SecurityProtocolType.Tls12;
                using (var wc = new WebClient())
                {
                    wc.Headers.Add("User-Agent", "GTA6-XUMA-Launcher/" + AppMeta.Version);
                    wc.DownloadProgressChanged += (s, ev) =>
                    {
                        Dispatcher.BeginInvoke(new Action(() =>
                        {
                            _progressBar.IsIndeterminate = false;
                            _progressBar.Value = ev.ProgressPercentage;
                            _statusSub.Text = string.Format("Baixando pacote ({0}% · {1:0.0} / {2:0.0} MB)...",
                                ev.ProgressPercentage, ev.BytesReceived / (1024.0 * 1024.0), Math.Max(1, ev.TotalBytesToReceive) / (1024.0 * 1024.0));
                        }));
                    };
                    await wc.DownloadFileTaskAsync(new Uri(_availableRelease.ZipUrl), zipPath);
                }

                _statusTitle.Text = "Extraindo atualização " + _availableRelease.Tag + "...";
                _progressBar.IsIndeterminate = true;
                await Task.Run(() => ZipFile.ExtractToDirectory(zipPath, extractDir));

                // Locate folder containing GTA6-XUMA.exe inside extracted archive
                string sourceDir = extractDir;
                if (!File.Exists(System.IO.Path.Combine(sourceDir, "GTA6-XUMA.exe")))
                {
                    string foundExe = Directory.EnumerateFiles(extractDir, "GTA6-XUMA.exe", SearchOption.AllDirectories).FirstOrDefault();
                    if (!string.IsNullOrEmpty(foundExe)) sourceDir = System.IO.Path.GetDirectoryName(foundExe);
                }

                string scriptPath = System.IO.Path.Combine(tempRoot, "apply_update.ps1");
                int pid = Process.GetCurrentProcess().Id;
                string targetDir = _engineDir;
                string selfExe = System.IO.Path.Combine(targetDir, "GTA6-XUMA.exe");

                var ps = new StringBuilder();
                ps.AppendLine("$ErrorActionPreference = 'SilentlyContinue'");
                ps.AppendLine("try { Wait-Process -Id " + pid + " -Timeout 15 } catch {}");
                ps.AppendLine("Start-Sleep -Milliseconds 600");
                ps.AppendLine("$src = '" + sourceDir.Replace("'", "''") + "'");
                ps.AppendLine("$dst = '" + targetDir.Replace("'", "''") + "'");
                ps.AppendLine("Get-ChildItem -Path $src -Force | ForEach-Object { Copy-Item -Path $_.FullName -Destination $dst -Recurse -Force }");
                ps.AppendLine("Start-Process -FilePath '" + selfExe.Replace("'", "''") + "' -WorkingDirectory $dst");
                ps.AppendLine("Start-Sleep -Seconds 2");
                ps.AppendLine("Remove-Item -Path '" + tempRoot.Replace("'", "''") + "' -Recurse -Force");
                File.WriteAllText(scriptPath, ps.ToString(), Encoding.UTF8);

                Process.Start(new ProcessStartInfo
                {
                    FileName = "powershell.exe",
                    Arguments = "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File \"" + scriptPath + "\"",
                    UseShellExecute = false,
                    CreateNoWindow = true
                });

                Application.Current.Shutdown();
            }
            catch (Exception ex)
            {
                MessageBox.Show("Erro ao aplicar atualização:\n" + ex.Message, "GTA6-XUMA — Atualizador", MessageBoxButton.OK, MessageBoxImage.Error);
                _isUpdating = false;
                _updateNowBtn.IsEnabled = true;
                HideProgress();
                SetButtonsEnabled(true);
            }
        }

        private void CancelActiveTask()
        {
            try
            {
                if (_activeProcess != null && !_activeProcess.HasExited)
                {
                    _activeProcess.Kill();
                }
            }
            catch { }
        }

        private void ShowProgress(string title, string sub, bool indeterminate, bool canCancel)
        {
            _statusTitle.Text = title;
            _statusSub.Text = sub;
            _progressBar.IsIndeterminate = indeterminate;
            _progressBar.Value = 0;
            _cancelTaskBtn.Visibility = canCancel ? Visibility.Visible : Visibility.Collapsed;
            _progressDrawer.Visibility = Visibility.Visible;
        }

        private void HideProgress()
        {
            _progressDrawer.Visibility = Visibility.Collapsed;
        }

        private void SetButtonsEnabled(bool enabled)
        {
            _playBtn.IsEnabled = enabled;
            _warmBtn.IsEnabled = enabled;
            _savesBtn.IsEnabled = enabled;
            _presetBox.IsEnabled = enabled;
            _controlsBox.IsEnabled = enabled;
            _promptsBox.IsEnabled = enabled;
            if (_gameLangBox != null) _gameLangBox.IsEnabled = enabled;
            if (_dlssInstallBtn != null) _dlssInstallBtn.IsEnabled = enabled;
        }

        // ---------------- UI HELPERS ----------------
        private static Button MakeSmallActionBtn(string text, string normalHex, string hoverHex)
        {
            var b = new Button
            {
                Height = 30,
                Padding = new Thickness(12, 0, 12, 0),
                Cursor = Cursors.Hand,
                Content = new TextBlock
                {
                    Text = text,
                    FontFamily = new FontFamily("Segoe UI Semibold"),
                    FontSize = 11,
                    Foreground = Brushes.White
                }
            };
            b.Template = MakeRoundedButtonTemplate(6, normalHex, hoverHex, normalHex);
            return b;
        }

        private static Border MakeBadge(string text, string accentHex)
        {
            var b = new Border
            {
                CornerRadius = new CornerRadius(4),
                Background = BrushHex("#CC0D1117"),
                BorderBrush = BrushHex(accentHex),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(8, 2, 8, 2),
                Margin = new Thickness(0, 0, 7, 0)
            };
            b.Child = new TextBlock
            {
                Text = text,
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 10,
                Foreground = BrushHex("#E2E8F0")
            };
            return b;
        }

        private static Border MakeStatCard(int col, string title, string initialVal, string accentHex, out TextBlock valueOut)
        {
            var border = new Border
            {
                CornerRadius = new CornerRadius(10),
                Background = BrushHex("#131A26"),
                BorderBrush = BrushHex("#222D40"),
                BorderThickness = new Thickness(1),
                Padding = new Thickness(14, 11, 14, 11),
                Margin = new Thickness(col == 0 ? 0 : 6, 0, col == 3 ? 0 : 6, 0)
            };
            Grid.SetColumn(border, col);

            var sp = new StackPanel();
            var headerRow = new StackPanel { Orientation = Orientation.Horizontal, Margin = new Thickness(0, 0, 0, 5) };
            headerRow.Children.Add(new Ellipse
            {
                Width = 7,
                Height = 7,
                Fill = BrushHex(accentHex),
                Margin = new Thickness(0, 0, 7, 0),
                VerticalAlignment = VerticalAlignment.Center
            });
            headerRow.Children.Add(new TextBlock
            {
                Text = title,
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 10.5,
                Foreground = BrushHex("#7E90AA")
            });
            sp.Children.Add(headerRow);

            valueOut = new TextBlock
            {
                Text = initialVal,
                FontFamily = new FontFamily("Segoe UI Semibold"),
                FontSize = 12.5,
                Foreground = Brushes.White,
                TextWrapping = TextWrapping.Wrap
            };
            sp.Children.Add(valueOut);

            border.Child = sp;
            return border;
        }

        private static Button MakeWindowBtn(string glyph, string normalHex, string hoverHex)
        {
            var b = new Button
            {
                Width = 32,
                Height = 28,
                Cursor = Cursors.Hand,
                Content = new TextBlock
                {
                    Text = glyph,
                    FontSize = 12,
                    Foreground = Brushes.White,
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center
                }
            };
            b.Template = MakeRoundedButtonTemplate(6, normalHex, hoverHex, hoverHex);
            return b;
        }

        private static ControlTemplate MakeRoundedButtonTemplate(double radius, string normalHex, string hoverHex, string pressHex)
        {
            var tpl = new ControlTemplate(typeof(Button));
            var borderFactory = new FrameworkElementFactory(typeof(Border), "bd");
            borderFactory.SetValue(Border.CornerRadiusProperty, new CornerRadius(radius));
            borderFactory.SetValue(Border.BackgroundProperty, BrushHex(normalHex));
            borderFactory.SetValue(Border.PaddingProperty, new TemplateBindingExtension(Button.PaddingProperty));

            var cpFactory = new FrameworkElementFactory(typeof(ContentPresenter));
            cpFactory.SetValue(ContentPresenter.HorizontalAlignmentProperty, HorizontalAlignment.Center);
            cpFactory.SetValue(ContentPresenter.VerticalAlignmentProperty, VerticalAlignment.Center);
            borderFactory.AppendChild(cpFactory);
            tpl.VisualTree = borderFactory;

            var hoverTrig = new Trigger { Property = UIElement.IsMouseOverProperty, Value = true };
            hoverTrig.Setters.Add(new Setter(Border.BackgroundProperty, BrushHex(hoverHex), "bd"));
            tpl.Triggers.Add(hoverTrig);

            var pressTrig = new Trigger { Property = ButtonBase.IsPressedProperty, Value = true };
            pressTrig.Setters.Add(new Setter(Border.BackgroundProperty, BrushHex(pressHex), "bd"));
            tpl.Triggers.Add(pressTrig);

            var disabledTrig = new Trigger { Property = UIElement.IsEnabledProperty, Value = false };
            disabledTrig.Setters.Add(new Setter(UIElement.OpacityProperty, 0.55, "bd"));
            tpl.Triggers.Add(disabledTrig);

            return tpl;
        }
    }

    public static class Program
    {
        [STAThread]
        public static void Main()
        {
            var app = new Application();
            app.Run(new MainWindow());
        }
    }
}


