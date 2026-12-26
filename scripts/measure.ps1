<#
.SYNOPSIS
  Repeatable performance measurements for Utter Harness on Windows.

.DESCRIPTION
  Builds two isolated profiles under target\measure-<guid> (small, and large:
  500 conversations, one with 2,000 messages, one with a ~4 MB book), serves a
  deterministic SSE provider stub on 127.0.0.1, drives the app with messages
  posted to its own window and prints a markdown table (also saved as
  results.md in that folder).

  No global input is injected: clicks and keys are PostMessageW calls to the
  launched app's HWND, re-checked to belong to the launched PID before every
  post. Focus moves only between the app window and a small window owned by
  this script. Keep the mouse pointer off the app window while it runs (real
  hover events would mix with the posted ones).

  Never reads or writes %LOCALAPPDATA%\Utter-Harness: every launch gets
  UTTER_STATE_DIR, an UTTER_ENV_FILE that does not exist and a dummy API key.
  Frame timings need a build with UTTER_PERF_LOG support (src/perf.rs);
  older builds report N/A for those rows.

.EXAMPLE
  powershell -NoProfile -ExecutionPolicy Bypass -File scripts\measure.ps1 -Exe target\release\utter-harness.exe
#>
[CmdletBinding()]
param(
    [string]$Exe,
    [ValidateRange(1, 600)][int]$IdleSeconds = 10,
    [ValidateRange(1, 60)][int]$SettleSeconds = 4
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2

$repo = Split-Path -Parent $PSScriptRoot
if (-not $Exe) { $Exe = Join-Path $repo 'target\release\utter-harness.exe' }
$Exe = (Resolve-Path -LiteralPath $Exe).Path

$source = @'
using System;
using System.Collections.Generic;
using System.Drawing;
using System.IO;
using System.Net;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Windows.Forms;

namespace UtterMeasure
{
    public static class Clock
    {
        public static long NowMs() { return DateTimeOffset.UtcNow.ToUnixTimeMilliseconds(); }
    }

    public static class Json
    {
        public static string Esc(string s)
        {
            var sb = new StringBuilder(s.Length + 16);
            sb.Append('"');
            foreach (char c in s)
            {
                switch (c)
                {
                    case '"': sb.Append("\\\""); break;
                    case '\\': sb.Append("\\\\"); break;
                    case '\n': sb.Append("\\n"); break;
                    case '\r': sb.Append("\\r"); break;
                    case '\t': sb.Append("\\t"); break;
                    default:
                        if (c < ' ') sb.Append("\\u").Append(((int)c).ToString("x4"));
                        else sb.Append(c);
                        break;
                }
            }
            return sb.Append('"').ToString();
        }
    }

    public static class Text
    {
        static readonly string[] Words = {
            "frame", "render", "layout", "atlas", "glyph", "stream", "token", "buffer", "window",
            "sidebar", "message", "cache", "shader", "vector", "signal", "budget", "latency",
            "profile", "thread", "queue", "index", "chapter", "harbor", "river", "lantern",
            "orbit", "quiet", "order", "measure", "clarity", "precise", "steady", "north"
        };

        public static string Words_(ref uint seed, int count)
        {
            var sb = new StringBuilder();
            for (int i = 0; i < count; i++)
            {
                seed = seed * 1664525u + 1013904223u;
                if (i > 0) sb.Append(' ');
                sb.Append(Words[(seed >> 8) % (uint)Words.Length]);
            }
            return sb.ToString();
        }

        public static string Paragraph(ref uint seed, int words)
        {
            string s = Words_(ref seed, words);
            return char.ToUpperInvariant(s[0]) + s.Substring(1) + ".";
        }

        public static string UserPrompt(int i)
        {
            uint seed = (uint)(i * 7919 + 1);
            return "Question " + i + ": how does the " + Words_(ref seed, 12) + " behave under load?";
        }

        public static string AssistantReply(int i)
        {
            uint seed = (uint)(i * 104729 + 3);
            var sb = new StringBuilder();
            sb.Append(Paragraph(ref seed, 45)).Append("\n\n");
            sb.Append("- ").Append(Paragraph(ref seed, 9)).Append("\n- ").Append(Paragraph(ref seed, 11))
              .Append("\n- `").Append(Words_(ref seed, 2).Replace(' ', '_')).Append("` keeps ")
              .Append(Words_(ref seed, 5)).Append("\n\n");
            if (i % 3 == 0)
            {
                sb.Append("```rust\n");
                for (int k = 0; k < 8; k++)
                    sb.Append("let v").Append(k).Append(" = input.").Append(Words_(ref seed, 1))
                      .Append("(").Append(k * 17 + i).Append(").max(").Append(k).Append(");\n");
                sb.Append("```\n\n");
            }
            if (i % 10 == 0)
                sb.Append("| Key | Value |\n|---|---|\n| frames | ").Append(i)
                  .Append(" |\n| tokens | ").Append(i * 3).Append(" |\n\n");
            sb.Append(Paragraph(ref seed, 30));
            return sb.ToString();
        }

        public static string StreamAnswer()
        {
            var sb = new StringBuilder();
            uint seed = 42;
            for (int s = 1; s <= 6; s++)
            {
                sb.Append("## Section ").Append(s).Append(": streamed answer\n\n");
                sb.Append(Paragraph(ref seed, 60)).Append(" It mixes **bold**, *italic* and `inline code`.\n\n");
                sb.Append("- ").Append(Paragraph(ref seed, 10)).Append("\n- ").Append(Paragraph(ref seed, 12))
                  .Append("\n- ").Append(Paragraph(ref seed, 8)).Append("\n\n");
                if (s % 2 == 1)
                {
                    sb.Append("```rust\n");
                    for (int k = 0; k < 14; k++)
                        sb.Append("fn step_").Append(s).Append('_').Append(k).Append("(x: u64) -> u64 { x.wrapping_mul(")
                          .Append(31 + k).Append(") ^ 0x5bd1_e995 }\n");
                    sb.Append("```\n\n");
                }
                else
                {
                    sb.Append("```python\n");
                    for (int k = 0; k < 14; k++)
                        sb.Append("def step_").Append(s).Append('_').Append(k).Append("(x):\n    return (x * ")
                          .Append(31 + k).Append(") ^ 0x5BD1E995\n");
                    sb.Append("```\n\n");
                }
                sb.Append("| Metric | Value |\n|---|---|\n| frames | ").Append(s * 60).Append(" |\n| chunks | ")
                  .Append(s * 32).Append(" |\n\n");
                sb.Append(Paragraph(ref seed, 40)).Append("\n\n");
            }
            return sb.ToString();
        }
    }

    public static class Fixtures
    {
        static readonly UTF8Encoding Utf8 = new UTF8Encoding(false);
        const long BaseMs = 1765000000000L;

        static void Message(StringBuilder sb, string id, string role, string content, string attachment)
        {
            sb.Append("{\"id\":").Append(Json.Esc(id)).Append(",\"role\":\"").Append(role)
              .Append("\",\"content\":").Append(Json.Esc(content));
            if (role == "assistant") sb.Append(",\"model\":\"measure-model\"");
            if (attachment != null) sb.Append(",\"attachments\":[").Append(attachment).Append(']');
            sb.Append('}');
        }

        static void Conversation(string dir, string id, string title, int pairs, long updated, string skill, string attachment)
        {
            var sb = new StringBuilder();
            sb.Append("{\"id\":").Append(Json.Esc(id)).Append(",\"title\":").Append(Json.Esc(title)).Append(",\"messages\":[");
            for (int i = 0; i < pairs; i++)
            {
                if (i > 0) sb.Append(',');
                Message(sb, id + "-u" + i, "user", Text.UserPrompt(i), i == 0 ? attachment : null);
                sb.Append(',');
                Message(sb, id + "-a" + i, "assistant", Text.AssistantReply(i), null);
            }
            sb.Append("],\"createdAt\":").Append(updated - 60000).Append(",\"updatedAt\":").Append(updated);
            if (skill != null) sb.Append(",\"skill\":\"").Append(skill).Append('"');
            sb.Append('}');
            File.WriteAllText(Path.Combine(dir, id + ".json"), sb.ToString(), Utf8);
        }

        static string BookAttachment(int targetChars)
        {
            var text = new StringBuilder(targetChars + 4096);
            uint seed = 7;
            int page = 1;
            while (text.Length < targetChars)
            {
                text.Append("[Page ").Append(page).Append("]\n");
                if (page % 40 == 1) text.Append("Chapter ").Append(page / 40 + 1).Append(": The ").Append(Text.Words_(ref seed, 2)).Append("\n\n");
                for (int p = 0; p < 6; p++) text.Append(Text.Paragraph(ref seed, 50)).Append("\n\n");
                page++;
            }
            string t = text.ToString();
            return "{\"id\":\"measure-book-att\",\"name\":\"measure-book.txt\",\"kind\":\"TXT\",\"size\":" + t.Length +
                   ",\"chars\":" + t.Length + ",\"text\":" + Json.Esc(t) + "}";
        }

        static void Common(string stateDir, string active, string[] tabs)
        {
            Directory.CreateDirectory(Path.Combine(stateDir, "conversations"));
            var tabJson = new StringBuilder();
            for (int i = 0; i < tabs.Length; i++) { if (i > 0) tabJson.Append(','); tabJson.Append(Json.Esc(tabs[i])); }
            File.WriteAllText(Path.Combine(stateDir, "state.json"),
                "{\"conversations\":[],\"activeId\":" + Json.Esc(active) +
                ",\"settings\":{\"model\":\"measure-model\",\"minimizeToTray\":false},\"theme\":\"light\",\"locale\":\"en\"," +
                "\"sidebarCollapsed\":false,\"introSeen\":true,\"openTabs\":[" + tabJson + "]}", Utf8);
            File.WriteAllText(Path.Combine(stateDir, "window.json"),
                "{\"x\":20.0,\"y\":20.0,\"width\":1100.0,\"height\":760.0,\"maximized\":false}", Utf8);
        }

        public static void Small(string stateDir)
        {
            Common(stateDir, "m-small", new[] { "m-small" });
            string conv = Path.Combine(stateDir, "conversations");
            Conversation(conv, "m-small", "Measure small chat", 3, BaseMs + 3000000, null, null);
            Conversation(conv, "m-chat-0001", "Measure chat 1", 2, BaseMs + 2000000, null, null);
            Conversation(conv, "m-chat-0002", "Measure chat 2", 2, BaseMs + 1000000, null, null);
        }

        // 500 conversations: the active small chat, a 2,000-message chat, a
        // ~4 MB book chat and 497 regular chats. Tabs: [small, book, large].
        public static void Large(string stateDir)
        {
            Common(stateDir, "m-small", new[] { "m-small", "m-book", "m-large" });
            string conv = Path.Combine(stateDir, "conversations");
            // Open-tab titles are long enough that every tab truncates to the
            // 150 px title cap, which makes tab positions fixed (see TabX).
            Conversation(conv, "m-small", "Measure small chat with a deliberately long tab title", 3, BaseMs + 9000000, null, null);
            Conversation(conv, "m-large", "Measure 2,000 messages with a deliberately long tab title", 1000, BaseMs + 8000000, null, null);
            Conversation(conv, "m-book", "Measure 4 MB book with a deliberately long tab title", 1, BaseMs + 7000000, "book", BookAttachment(4 * 1024 * 1024));
            for (int i = 1; i <= 497; i++)
                Conversation(conv, "m-chat-" + i.ToString("0000"), "Measure chat " + i + " " + Text.UserPrompt(i).Substring(0, 24),
                    2 + i % 4, BaseMs + 6000000 - i * 10000L, null, null);
        }
    }

    // Loopback OpenAI-compatible provider: GET /v1/models and a paced SSE stream.
    public class SseStub
    {
        HttpListener listener;
        Thread thread;
        readonly string answer = Text.StreamAnswer();
        public int Port;
        public int ChunkChars = 24;
        public int ChunkDelayMs = 15;
        public volatile int Completions;
        public volatile int ModelRequests;
        public long StreamStartMs;
        public long StreamEndMs;

        public void Start()
        {
            var probe = new System.Net.Sockets.TcpListener(IPAddress.Loopback, 0);
            probe.Start();
            Port = ((IPEndPoint)probe.LocalEndpoint).Port;
            probe.Stop();
            listener = new HttpListener();
            listener.Prefixes.Add("http://127.0.0.1:" + Port + "/");
            listener.Start();
            thread = new Thread(Loop);
            thread.IsBackground = true;
            thread.Start();
        }

        public void Stop()
        {
            if (listener == null) return;
            try { listener.Stop(); listener.Close(); } catch { }
            if (thread != null) thread.Join(5000);
            listener = null;
        }

        void Loop()
        {
            while (true)
            {
                HttpListenerContext ctx;
                try { ctx = listener.GetContext(); } catch { return; }
                try { Handle(ctx); } catch { }
                try { ctx.Response.Close(); } catch { }
            }
        }

        static void Write(Stream s, string text)
        {
            byte[] b = Encoding.UTF8.GetBytes(text);
            s.Write(b, 0, b.Length);
            s.Flush();
        }

        void Handle(HttpListenerContext ctx)
        {
            string path = ctx.Request.Url.AbsolutePath.TrimEnd('/');
            var res = ctx.Response;
            if (ctx.Request.HttpMethod == "GET" && path.EndsWith("/models"))
            {
                ModelRequests++;
                res.ContentType = "application/json";
                Write(res.OutputStream, "{\"object\":\"list\",\"data\":[{\"id\":\"measure-model\",\"context_length\":131072}]}");
                return;
            }
            if (ctx.Request.HttpMethod != "POST" || !path.EndsWith("/chat/completions"))
            {
                res.StatusCode = 404;
                return;
            }
            using (var r = new StreamReader(ctx.Request.InputStream)) r.ReadToEnd();
            res.ContentType = "text/event-stream";
            res.SendChunked = true;
            res.Headers["Cache-Control"] = "no-cache";
            var o = res.OutputStream;
            StreamEndMs = 0;
            StreamStartMs = Clock.NowMs();
            Completions++;
            for (int i = 0; i < answer.Length; i += ChunkChars)
            {
                string part = answer.Substring(i, Math.Min(ChunkChars, answer.Length - i));
                Write(o, "data: {\"id\":\"measure\",\"object\":\"chat.completion.chunk\",\"model\":\"measure-model\",\"choices\":[{\"index\":0,\"delta\":{\"content\":"
                    + Json.Esc(part) + "},\"finish_reason\":null}]}\n\n");
                Thread.Sleep(ChunkDelayMs);
            }
            Write(o, "data: {\"id\":\"measure\",\"object\":\"chat.completion.chunk\",\"model\":\"measure-model\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n");
            Write(o, "data: [DONE]\n\n");
            StreamEndMs = Clock.NowMs();
        }
    }

    public class FrameStats
    {
        public bool Available;
        public long FirstFrameMs;
        public int Count;
        public double P50Ms, P95Ms, MaxMs;
    }

    public static class PerfLog
    {
        // The app keeps the log open for appending; share everything.
        static string[] Lines(string path)
        {
            if (!File.Exists(path)) return null;
            using (var fs = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite | FileShare.Delete))
            using (var r = new StreamReader(fs))
                return r.ReadToEnd().Split(new[] { '\n' }, StringSplitOptions.RemoveEmptyEntries);
        }

        public static FrameStats Read(string path, long fromMs, long toMs)
        {
            var st = new FrameStats();
            string[] lines = Lines(path);
            if (lines == null) return st;
            st.Available = true;
            var durations = new List<long>();
            foreach (string raw in lines)
            {
                string[] f = raw.Trim().Split(' ');
                if (f.Length == 2 && f[0] == "first_frame") { st.FirstFrameMs = long.Parse(f[1]); continue; }
                if (f.Length != 3 || f[0] != "f") continue;
                long ts = long.Parse(f[1]);
                if (ts >= fromMs && ts <= toMs) durations.Add(long.Parse(f[2]));
            }
            st.Count = durations.Count;
            if (durations.Count > 0)
            {
                durations.Sort();
                st.P50Ms = Rank(durations, 0.50) / 1000.0;
                st.P95Ms = Rank(durations, 0.95) / 1000.0;
                st.MaxMs = durations[durations.Count - 1] / 1000.0;
            }
            return st;
        }

        static long Rank(List<long> sorted, double q)
        {
            int idx = (int)Math.Ceiling(q * sorted.Count) - 1;
            return sorted[Math.Max(0, Math.Min(sorted.Count - 1, idx))];
        }
    }

    // A small window owned by this script's process. Activating it gives the
    // unfocused sample without touching any of the user's windows.
    public class Decoy : IDisposable
    {
        Form form;
        Thread thread;
        public IntPtr Handle;

        public Decoy(int x, int y)
        {
            var ready = new ManualResetEvent(false);
            thread = new Thread(() =>
            {
                form = new Form();
                form.Text = "utter-measure focus window";
                form.FormBorderStyle = FormBorderStyle.FixedToolWindow;
                form.StartPosition = FormStartPosition.Manual;
                form.Bounds = new Rectangle(x, y, 240, 110);
                form.ShowInTaskbar = false;
                form.Shown += (s, e) => { Handle = form.Handle; ready.Set(); };
                Application.Run(form);
            });
            thread.SetApartmentState(ApartmentState.STA);
            thread.IsBackground = true;
            thread.Start();
            ready.WaitOne(10000);
        }

        public void Dispose()
        {
            var f = form;
            form = null;
            if (f != null) { try { f.Invoke((MethodInvoker)delegate { f.Close(); }); } catch { } }
            if (thread != null) thread.Join(5000);
        }
    }

    // Drives one window of one process with posted messages only. Nothing is
    // injected into the global input stream, so no other window can receive
    // input; every post re-checks that the HWND still belongs to the PID.
    public class AppWindow
    {
        [StructLayout(LayoutKind.Sequential)] struct RECT { public int Left, Top, Right, Bottom; }
        delegate bool EnumProc(IntPtr h, IntPtr l);

        [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc cb, IntPtr l);
        [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
        [DllImport("user32.dll")] static extern bool IsWindow(IntPtr h);
        [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
        [DllImport("user32.dll")] static extern int GetWindowTextLengthW(IntPtr h);
        [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
        [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr h);
        [DllImport("user32.dll")] static extern bool ShowWindow(IntPtr h, int cmd);
        [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr h, out RECT r);
        [DllImport("user32.dll")] static extern uint GetDpiForWindow(IntPtr h);
        [DllImport("user32.dll")] static extern uint MapVirtualKeyW(uint code, uint type);
        [DllImport("user32.dll")] static extern bool PostMessageW(IntPtr h, uint msg, IntPtr w, IntPtr l);
        [DllImport("user32.dll")] static extern IntPtr SetProcessDpiAwarenessContext(IntPtr ctx);

        // Per-monitor aware, so client rects are physical pixels like the app's.
        public static void EnableDpiAwareness() { try { SetProcessDpiAwarenessContext(new IntPtr(-4)); } catch { } }

        const uint WM_CLOSE = 0x0010, WM_KEYDOWN = 0x0100, WM_KEYUP = 0x0101, WM_MOUSEMOVE = 0x0200,
            WM_LBUTTONDOWN = 0x0201, WM_LBUTTONUP = 0x0202, WM_MBUTTONDOWN = 0x0207, WM_MBUTTONUP = 0x0208;
        const int MK_LBUTTON = 0x1, MK_MBUTTON = 0x10;
        public const ushort VK_RETURN = 0x0D, VK_SPACE = 0x20;

        public readonly IntPtr Hwnd;
        readonly uint pid;

        AppWindow(IntPtr hwnd, uint pid) { Hwnd = hwnd; this.pid = pid; }

        public static AppWindow Find(int pid)
        {
            IntPtr found = IntPtr.Zero;
            EnumWindows((h, l) =>
            {
                uint owner;
                GetWindowThreadProcessId(h, out owner);
                if (owner == (uint)pid && IsWindowVisible(h) && GetWindowTextLengthW(h) > 0) { found = h; return false; }
                return true;
            }, IntPtr.Zero);
            return found == IntPtr.Zero ? null : new AppWindow(found, (uint)pid);
        }

        public bool Owned()
        {
            uint owner;
            return IsWindow(Hwnd) && GetWindowThreadProcessId(Hwnd, out owner) != 0 && owner == pid;
        }

        void Post(uint msg, long w, long l)
        {
            if (!Owned()) throw new InvalidOperationException("Window no longer belongs to the launched process; nothing posted.");
            PostMessageW(Hwnd, msg, new IntPtr(w), new IntPtr(l));
        }

        public bool IsForeground() { return GetForegroundWindow() == Hwnd; }

        public static bool IsForeground(IntPtr h) { return GetForegroundWindow() == h; }

        // Windows may refuse when this process lacks foreground rights; the
        // caller records the outcome instead of forcing it.
        public static bool Activate(IntPtr h)
        {
            for (int i = 0; i < 5 && GetForegroundWindow() != h; i++) { SetForegroundWindow(h); Thread.Sleep(150); }
            return GetForegroundWindow() == h;
        }

        public bool Activate() { return Owned() && Activate(Hwnd); }

        public void Minimize() { if (Owned()) ShowWindow(Hwnd, 6); }
        public void Restore() { if (Owned()) ShowWindow(Hwnd, 9); }

        // Client pixel lParam for a logical offset; negative values count from
        // the right/bottom edge.
        long Point(double lx, double ly)
        {
            RECT r;
            GetClientRect(Hwnd, out r);
            double scale = GetDpiForWindow(Hwnd) / 96.0;
            int x = (int)Math.Round(lx * scale), y = (int)Math.Round(ly * scale);
            if (lx < 0) x = r.Right + x;
            if (ly < 0) y = r.Bottom + y;
            return (long)(((uint)(y & 0xFFFF) << 16) | (uint)(x & 0xFFFF));
        }

        void Click(double lx, double ly, uint down, uint up, int mk)
        {
            long p = Point(lx, ly);
            Post(WM_MOUSEMOVE, 0, p);
            Thread.Sleep(80);
            Post(down, mk, p);
            Thread.Sleep(50);
            Post(up, 0, p);
            Thread.Sleep(80);
        }

        public void Click(double lx, double ly) { Click(lx, ly, WM_LBUTTONDOWN, WM_LBUTTONUP, MK_LBUTTON); }
        public void MiddleClick(double lx, double ly) { Click(lx, ly, WM_MBUTTONDOWN, WM_MBUTTONUP, MK_MBUTTON); }

        public void Key(ushort vk)
        {
            long scan = MapVirtualKeyW(vk, 0) & 0xFF;
            Post(WM_KEYDOWN, vk, 1 | (scan << 16));
            Thread.Sleep(20);
            Post(WM_KEYUP, vk, 1 | (scan << 16) | (1L << 30) | (1L << 31));
            Thread.Sleep(30);
        }

        // Lowercase ASCII letters and spaces as posted key presses (the app
        // reads typed text from WM_KEYDOWN).
        public void Type(string text)
        {
            foreach (char c in text) Key(c == ' ' ? VK_SPACE : (ushort)char.ToUpperInvariant(c));
        }

        public void Close() { if (Owned()) PostMessageW(Hwnd, WM_CLOSE, IntPtr.Zero, IntPtr.Zero); }
    }
}
'@

Add-Type -TypeDefinition $source -ReferencedAssemblies System.Windows.Forms, System.Drawing
[UtterMeasure.AppWindow]::EnableDpiAwareness()

# Logical layout of the 1100x760 fixture window with the sidebar open (sidebar
# 280 px, stage inset 10 px + 1.5 px border, tab strip 10 px padding, 4 px top
# padding, 26 px tabs 4 px apart). Every open-tab title truncates at 150 px, so
# a tab is 9 + 150 + 6 + 17 + 9 = 191 px wide.
$TabY = 38 + 10 + 1.5 + 4 + 15
function Get-TabX([int]$index) { 280 + 1.5 + 10 + $index * 195 + 80 }
$ComposerX = 685
$ComposerY = -122

$runId = [guid]::NewGuid().ToString('N')
$outDir = Join-Path $repo "target\measure-$runId"
New-Item -ItemType Directory -Force -Path $outDir | Out-Null

function Get-Mb([long]$bytes) { '{0:N1}' -f ($bytes / 1MB) }
function Format-Ms($v) { if ($null -eq $v) { 'N/A' } else { '{0:N1}' -f $v } }

# CPU (% of one core), memory and perf-log frames over a wall-clock window.
function Measure-Window($proc, [string]$perfLog, [int]$seconds) {
    $proc.Refresh()
    $cpu0 = $proc.TotalProcessorTime
    $from = [UtterMeasure.Clock]::NowMs()
    $sw = [Diagnostics.Stopwatch]::StartNew()
    Start-Sleep -Seconds $seconds
    $proc.Refresh()
    $cpu = ($proc.TotalProcessorTime - $cpu0).TotalMilliseconds / $sw.Elapsed.TotalMilliseconds * 100
    $to = [UtterMeasure.Clock]::NowMs()
    $frames = [UtterMeasure.PerfLog]::Read($perfLog, $from, $to)
    [pscustomobject]@{
        Cpu     = '{0:N1}' -f $cpu
        Ws      = Get-Mb $proc.WorkingSet64
        Private = Get-Mb $proc.PrivateMemorySize64
        Fps     = if ($frames.Available) { '{0:N1}' -f ($frames.Count / ($to - $from) * 1000) } else { 'N/A' }
    }
}

function Wait-Until([scriptblock]$cond, [int]$timeoutMs) {
    $sw = [Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt $timeoutMs) {
        if (& $cond) { return $true }
        Start-Sleep -Milliseconds 5
    }
    return $false
}

# The app persists the active chat on every switch; works on builds without a perf log.
function Get-ActiveId([string]$stateDir) {
    try { return (Get-Content -LiteralPath (Join-Path $stateDir 'state.json') -Raw | ConvertFrom-Json).activeId } catch { return $null }
}

function Invoke-Profile([string]$name, [bool]$large, $stub, $notes, [switch]$WarmUp) {
    $dir = Join-Path $outDir $name
    $stateDir = Join-Path $dir 'state'
    $tmpDir = Join-Path $dir 'tmp'
    New-Item -ItemType Directory -Force -Path $stateDir, $tmpDir | Out-Null
    if ($large) { [UtterMeasure.Fixtures]::Large($stateDir) } else { [UtterMeasure.Fixtures]::Small($stateDir) }
    $perfLog = Join-Path $dir 'perf.log'
    $r = [ordered]@{}

    $psi = New-Object Diagnostics.ProcessStartInfo $Exe
    $psi.UseShellExecute = $false
    $psi.WorkingDirectory = $dir
    $vars = $psi.EnvironmentVariables
    foreach ($k in @('API_KEY', 'API_BASE_URL', 'MODEL', 'REASONING_EFFORT', 'REQUEST_TIMEOUT_MS', 'STREAM_INCLUDE_USAGE',
            'SYSTEM_PROMPT', 'TAVILY_API_KEY', 'ABL_API_KEY', 'ABL_API_BASE_URL', 'ABL_MODEL', 'SUBQ_API_KEY',
            'SUBQ_API_BASE_URL', 'SUBQ_MODEL', 'HTTP_PROXY', 'HTTPS_PROXY', 'ALL_PROXY', 'UTTER_PERF_LOG')) {
        if ($vars.ContainsKey($k)) { $vars.Remove($k) }
    }
    $vars['UTTER_STATE_DIR'] = $stateDir
    $vars['UTTER_ENV_FILE'] = Join-Path $dir 'missing.env'
    $vars['UTTER_PERF_LOG'] = $perfLog
    $vars['API_KEY'] = 'measure-dummy-key'
    $vars['API_BASE_URL'] = "http://127.0.0.1:$($stub.Port)/v1"
    $vars['MODEL'] = 'measure-model'
    $vars['NO_PROXY'] = '127.0.0.1,localhost'
    $vars['TEMP'] = $tmpDir
    $vars['TMP'] = $tmpDir

    $proc = $null
    try {
        $t0 = [UtterMeasure.Clock]::NowMs()
        $sw = [Diagnostics.Stopwatch]::StartNew()
        $proc = [Diagnostics.Process]::Start($psi)
        $script:win = $null
        $found = Wait-Until { $script:win = [UtterMeasure.AppWindow]::Find($proc.Id); $null -ne $script:win } 60000
        if (-not $found) { throw "$name`: no window within 60 s" }
        $win = $script:win
        $r['Launch to first window (ms)'] = '{0:N0}' -f $sw.Elapsed.TotalMilliseconds
        if ($WarmUp) {
            # Discarded launch: loads the exe and fonts into the OS file cache.
            Start-Sleep -Seconds 2
            $win.Close()
            if (-not $proc.WaitForExit(20000)) { $proc.Kill(); $proc.WaitForExit(5000) | Out-Null }
            return $r
        }
        Start-Sleep -Seconds $SettleSeconds
        $first = [UtterMeasure.PerfLog]::Read($perfLog, 0, 0)
        $r['Launch to first frame (ms)'] = if ($first.Available -and $first.FirstFrameMs -gt 0) { '{0:N0}' -f ($first.FirstFrameMs - $t0) } else { 'N/A' }

        # Focused idle: SetForegroundWindow on the app's own window.
        if (-not $win.Activate()) { $notes.Add("${name}: Windows refused to bring the app to the foreground; the focused idle row was sampled unfocused") }
        Start-Sleep -Seconds 1
        $m = Measure-Window $proc $perfLog $IdleSeconds
        $r['Idle focused CPU (% of one core)'] = $m.Cpu
        $r['Idle focused frames/s'] = $m.Fps
        $r['Idle focused working set / private (MB)'] = "$($m.Ws) / $($m.Private)"

        # Unfocused idle: a window owned by this script takes the foreground,
        # then closes. None of the user's windows are activated.
        $decoy = New-Object UtterMeasure.Decoy -ArgumentList ($screen.Right - 260), ($screen.Bottom - 130)
        try {
            [UtterMeasure.AppWindow]::Activate($decoy.Handle) | Out-Null
            Start-Sleep -Seconds 1
            if ($win.IsForeground()) { $notes.Add("${name}: the app kept the foreground during the unfocused idle window") }
            $m = Measure-Window $proc $perfLog $IdleSeconds
        } finally { $decoy.Dispose() }
        $r['Idle unfocused CPU (% of one core)'] = $m.Cpu
        $r['Idle unfocused frames/s'] = $m.Fps
        $r['Idle unfocused working set / private (MB)'] = "$($m.Ws) / $($m.Private)"

        # Minimized idle: ShowWindow(SW_MINIMIZE), then SW_RESTORE.
        $win.Minimize()
        Start-Sleep -Seconds 1
        $m = Measure-Window $proc $perfLog $IdleSeconds
        $win.Restore()
        $r['Idle minimized CPU (% of one core)'] = $m.Cpu
        $r['Idle minimized frames/s'] = $m.Fps
        $r['Idle minimized working set / private (MB)'] = "$($m.Ws) / $($m.Private)"

        # Streaming: posted click on the composer textarea, posted key presses
        # for the prompt, posted Enter.
        if (-not $win.Activate()) { $notes.Add("${name}: Windows refused to bring the app to the foreground; streaming was sampled unfocused") }
        Start-Sleep -Seconds 1
        $before = $stub.Completions
        $started = $false
        for ($attempt = 1; $attempt -le 2 -and -not $started; $attempt++) {
            $win.Click($ComposerX, $ComposerY)
            Start-Sleep -Milliseconds 400
            $win.Type('measure streaming frames')
            $proc.Refresh()
            $cpu0 = $proc.TotalProcessorTime
            $swStream = [Diagnostics.Stopwatch]::StartNew()
            $win.Key([UtterMeasure.AppWindow]::VK_RETURN)
            $started = Wait-Until { $stub.Completions -gt $before } 5000
        }
        $ended = $started -and (Wait-Until { $stub.StreamEndMs -gt 0 } 120000)
        if ($ended) {
            Start-Sleep -Milliseconds 500
            $proc.Refresh()
            $cpu = ($proc.TotalProcessorTime - $cpu0).TotalMilliseconds / $swStream.Elapsed.TotalMilliseconds * 100
            $f = [UtterMeasure.PerfLog]::Read($perfLog, $stub.StreamStartMs, $stub.StreamEndMs + 500)
            $r['Streaming duration (s)'] = '{0:N1}' -f (($stub.StreamEndMs - $stub.StreamStartMs) / 1000)
            $r['Streaming CPU (% of one core)'] = '{0:N1}' -f $cpu
            if ($f.Available) {
                $r['Streaming frames rendered'] = $f.Count
                $r['Streaming frame time p50 / p95 / max (ms)'] = '{0} / {1} / {2}' -f (Format-Ms $f.P50Ms), (Format-Ms $f.P95Ms), (Format-Ms $f.MaxMs)
            } else {
                $r['Streaming frames rendered'] = 'N/A'
                $r['Streaming frame time p50 / p95 / max (ms)'] = 'N/A'
            }
            Start-Sleep -Seconds 1
            $proc.Refresh()
            $r['After streaming working set / private (MB)'] = "$(Get-Mb $proc.WorkingSet64) / $(Get-Mb $proc.PrivateMemorySize64)"
        } else {
            $notes.Add("${name}: the stub received no completion request; streaming rows are N/A")
            foreach ($k in 'Streaming duration (s)', 'Streaming CPU (% of one core)', 'Streaming frames rendered',
                'Streaming frame time p50 / p95 / max (ms)', 'After streaming working set / private (MB)') { $r[$k] = 'N/A' }
        }

        if ($large) {
            # Tabs are [small, book, large] with small active. A posted click
            # on tab 2 opens the 2,000-message chat; posted middle-clicks then
            # close it (the last tab, so book becomes active) and the book tab
            # (small becomes active). Modifier shortcuts are not used: posted
            # messages do not change the keyboard state GPUI reads.
            $steps = @(
                @{ Label = 'Open 2,000-message chat'; Expect = 'm-large'; Tab = 2; Middle = $false },
                @{ Label = 'Close it (4 MB book chat active)'; Expect = 'm-book'; Tab = 2; Middle = $true },
                @{ Label = 'Close book (small chat active)'; Expect = 'm-small'; Tab = 1; Middle = $true }
            )
            foreach ($s in $steps) {
                $from = [UtterMeasure.Clock]::NowMs()
                $proc.Refresh()
                $cpu0 = $proc.TotalProcessorTime
                if ($s.Middle) { $win.MiddleClick((Get-TabX $s.Tab), $TabY) } else { $win.Click((Get-TabX $s.Tab), $TabY) }
                Start-Sleep -Seconds $SettleSeconds
                $proc.Refresh()
                $f = [UtterMeasure.PerfLog]::Read($perfLog, $from, [UtterMeasure.Clock]::NowMs())
                $cpuMs = ($proc.TotalProcessorTime - $cpu0).TotalMilliseconds
                $r["$($s.Label): working set / private (MB)"] = "$(Get-Mb $proc.WorkingSet64) / $(Get-Mb $proc.PrivateMemorySize64)"
                $r["$($s.Label): CPU time (ms) / longest frame (ms)"] = '{0:N0} / {1}' -f $cpuMs, $(if ($f.Available -and $f.Count -gt 0) { Format-Ms $f.MaxMs } else { 'N/A' })
                $active = Get-ActiveId $stateDir
                if ($active -ne $s.Expect) { $notes.Add("${name}: '$($s.Label)' left '$active' active instead of '$($s.Expect)'") }
            }
        }

        $win.Close()
        if (-not $proc.WaitForExit(20000)) {
            $notes.Add("${name}: app did not exit within 20 s of WM_CLOSE; killed")
            $proc.Kill()
            $proc.WaitForExit(5000) | Out-Null
        }
    } finally {
        if ($proc -and -not $proc.HasExited) { $proc.Kill(); $proc.WaitForExit(5000) | Out-Null }
        if ($proc) { $proc.Dispose() }
    }
    return $r
}

Write-Host "Measuring $Exe"
Write-Host 'Input goes only to the launched app window (posted messages). Avoid hovering the mouse over it.'
$stub = New-Object UtterMeasure.SseStub
$notes = New-Object System.Collections.Generic.List[string]
$results = [ordered]@{}
$screen = [System.Windows.Forms.Screen]::PrimaryScreen.WorkingArea
try {
    $stub.Start()
    Invoke-Profile 'warmup' $false $stub $notes -WarmUp | Out-Null
    $results['small'] = Invoke-Profile 'small' $false $stub $notes
    $results['large'] = Invoke-Profile 'large' $true $stub $notes
} finally {
    $stub.Stop()
    foreach ($name in 'warmup', 'small', 'large') {
        $dir = Join-Path $outDir $name
        if (Test-Path -LiteralPath $dir) { Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue }
    }
}

$info = Get-Item -LiteralPath $Exe
$cpuName = (Get-CimInstance Win32_Processor | Select-Object -First 1).Name.Trim()
$lines = New-Object System.Collections.Generic.List[string]
$lines.Add("# Utter Harness measurements")
$lines.Add('')
$lines.Add("- Exe: ``$Exe`` ($('{0:N1}' -f ($info.Length / 1MB)) MB, built $($info.LastWriteTime.ToString('yyyy-MM-dd HH:mm')))")
$lines.Add("- Run: $(Get-Date -Format 'yyyy-MM-dd HH:mm'), $cpuName, $([Environment]::ProcessorCount) logical CPUs, idle windows $IdleSeconds s, settle $SettleSeconds s")
$lines.Add('- Small: 3 chats (6, 4, 4 messages). Large: 500 chats incl. one with 2,000 messages and one with a 4 MB book attachment.')
$lines.Add("- Stream: $([UtterMeasure.Text]::StreamAnswer().Length) chars of markdown with code blocks and tables, $($stub.ChunkChars)-char chunks every $($stub.ChunkDelayMs) ms.")
$lines.Add('')
$lines.Add('| Metric | Small profile | Large profile |')
$lines.Add('|---|---:|---:|')
$keys = New-Object System.Collections.Generic.List[string]
foreach ($k in $results['small'].Keys) { $keys.Add($k) }
foreach ($k in $results['large'].Keys) { if (-not $keys.Contains($k)) { $keys.Add($k) } }
foreach ($k in $keys) {
    $s = if ($results['small'].Contains($k)) { $results['small'][$k] } else { '-' }
    $l = if ($results['large'].Contains($k)) { $results['large'][$k] } else { '-' }
    $lines.Add("| $k | $s | $l |")
}
if ($notes.Count -gt 0) {
    $lines.Add('')
    foreach ($n in $notes) { $lines.Add("- Note: $n") }
}
$md = $lines -join "`r`n"
$resultsPath = Join-Path $outDir 'results.md'
[IO.File]::WriteAllText($resultsPath, $md + "`r`n", (New-Object Text.UTF8Encoding $false))
Write-Output $md
Write-Host ''
Write-Host "Saved $resultsPath"
