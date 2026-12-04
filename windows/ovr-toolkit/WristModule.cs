using System;
using System.Collections.Generic;
using System.IO;
using System.Net;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Runtime.Serialization;
using System.Runtime.Serialization.Json;
using System.Security.Cryptography;
using System.Text;
using System.Threading;
using OVRToolkit.Modules;

[assembly: AssemblyTitle("Lummix for OVR Toolkit")]
[assembly: AssemblyVersion("1.0.0.0")]
[assembly: System.Runtime.Versioning.TargetFramework(".NETFramework,Version=v4.7.2")]

namespace Lummix.OVRToolkit
{
    // OVR Toolkit invokes Start and Update on Unity's main thread.
    public sealed class WristModule : global::OVRToolkit.Modules.Module
    {
        private readonly object gate = new object();
        private Snapshot displayed;
        private Snapshot received;
        private byte[] queued;
        private bool working;
        private DateTime nextPoll;
        private string lastView;

        public override void Start()
        {
            InitModule("Lummix", null);
            Render(null);
        }

        public override void Update()
        {
            Snapshot current;
            lock (gate)
            {
                current = received;
                if (!working && (queued != null || DateTime.UtcNow >= nextPoll))
                {
                    byte[] request = queued;
                    queued = null;
                    working = true;
                    ThreadPool.QueueUserWorkItem(delegate { Poll(request); });
                }
            }
            Render(current);
        }

        private void Poll(byte[] change)
        {
            Snapshot result = null;
            try
            {
                string grant = NativeGrant.Read();
                if (!String.IsNullOrEmpty(grant))
                {
                    if (change != null)
                    {
                        try { Client.Exchange(grant, change); }
                        catch (WebException) { /* A stale button can refresh its state immediately. */ }
                    }
                    result = Client.Exchange(grant, null);
                }
            }
            catch (Exception) { /* The next poll retries host startup, revocation and stale actions. */ }
            lock (gate)
            {
                received = result;
                nextPoll = DateTime.UtcNow.AddSeconds(result == null ? 3 : 1.2);
                working = false;
            }
        }

        private void Queue(Snapshot frame, string body)
        {
            lock (gate)
            {
                if (displayed != frame || received == null || received.Signature() != frame.Signature() || queued != null) return;
                queued = Encoding.UTF8.GetBytes(body);
            }
        }

        internal static string Label(string text)
        {
            if (String.IsNullOrEmpty(text)) return "";
            StringBuilder label = new StringBuilder();
            foreach (char c in text)
            {
                if (label.Length >= 96) break;
                if (!Char.IsControl(c) && c != '<' && c != '>') label.Append(c);
            }
            return label.ToString().Trim();
        }

        private void Render(Snapshot s)
        {
            string signature = s == null ? "offline" : s.Signature();
            if (signature == lastView) return;
            lastView = signature;
            displayed = s;
            SetContents(Contents(s));
        }

        private object[] Contents(Snapshot s)
        {
            var rows = new List<object>();
            rows.Add(new Header("Lummix"));
            if (s == null) rows.Add(new Header("Open Lummix on your PC to connect."));
            else
            {
                if (s.micMuted.HasValue) AddMute(rows, s, "micMuted", s.micMuted.Value, "microphone");
                if (s.musicMuted.HasValue) AddMute(rows, s, "musicMuted", s.musicMuted.Value, "outgoing music");
                string title = Label(s.title), artist = Label(s.artist);
                if (title.Length > 0) rows.Add(new Header(title + (artist.Length > 0 ? " \u00b7 " + artist : "")));
                if (s.canPrevious) Transport(rows, s, "Previous", "previous");
                if (s.canToggle) Transport(rows, s, s.playing ? "Pause" : "Play", "toggle");
                if (s.canNext) Transport(rows, s, "Next", "next");
                if (s.canStop) Transport(rows, s, "Stop", "stop");
                if (s.playerVolume.HasValue)
                {
                    int value = s.playerVolume.Value;
                    int step = s.playerVolumeStep >= 1 && s.playerVolumeStep <= 100 ? s.playerVolumeStep : 1;
                    rows.Add(new Header("Listening volume " + value + "%"));
                    if (value == 0) rows.Add(new Header("Spotify is silent in the VRChat mix."));
                    if (value > 0) Volume(rows, s, "Quieter", (value - 1) / step * step);
                    if (value < 100) Volume(rows, s, "Louder", Math.Min(100, (value / step + 1) * step));
                }
                else rows.Add(new Header("Open Spotify in Lummix for listening volume."));
            }
            return rows.ToArray();
        }

        private void AddMute(List<object> rows, Snapshot s, string key, bool muted, string label)
        {
            string body = "{\"" + key + "\":" + (muted ? "false" : "true") + "}";
            rows.Add(new Button((muted ? "Unmute " : "Mute ") + label, null, () => Queue(s, body)));
        }
        private void Transport(List<object> rows, Snapshot s, string label, string action)
        {
            string body = "{\"webTransport\":\"" + action + "\",\"revision\":" + s.revision + "}";
            rows.Add(new Button(label, null, () => Queue(s, body)));
        }
        private void Volume(List<object> rows, Snapshot s, string label, int value)
        {
            string body = "{\"playerVolume\":" + value + ",\"volumeRevision\":" + s.volumeRevision + "}";
            rows.Add(new Button(label, null, () => Queue(s, body)));
        }
    }

    [DataContract]
    internal sealed class Snapshot
    {
        [DataMember] public bool? micMuted { get; set; }
        [DataMember] public bool? musicMuted { get; set; }
        [DataMember] public string title { get; set; }
        [DataMember] public string artist { get; set; }
        [DataMember] public int? playerVolume { get; set; }
        [DataMember] public int playerVolumeStep { get; set; }
        [DataMember] public ulong volumeRevision { get; set; }
        [DataMember] public ulong revision { get; set; }
        [DataMember] public bool playing { get; set; }
        [DataMember] public bool canPrevious { get; set; }
        [DataMember] public bool canToggle { get; set; }
        [DataMember] public bool canNext { get; set; }
        [DataMember] public bool canStop { get; set; }
        public string Signature()
        {
            return String.Join("\n", new object[] { micMuted, musicMuted, title, artist, playerVolume, playerVolumeStep,
                volumeRevision, revision, playing, canPrevious, canToggle, canNext, canStop });
        }
    }

    internal static class Client
    {
        private static readonly Uri Endpoint = new Uri("http://127.0.0.1:41839/ovr-toolkit/module");
        private static string Proof(string grant, string direction, string nonce, byte[] body)
        {
            byte[] prefix = Encoding.UTF8.GetBytes("Lummix OVR Toolkit v1\n" + direction + "\n" + nonce + "\n");
            byte[] message = new byte[prefix.Length + (body == null ? 0 : body.Length)];
            Buffer.BlockCopy(prefix, 0, message, 0, prefix.Length);
            if (body != null) Buffer.BlockCopy(body, 0, message, prefix.Length, body.Length);
            using (var hmac = new HMACSHA256(Encoding.UTF8.GetBytes(grant)))
                return BitConverter.ToString(hmac.ComputeHash(message)).Replace("-", "").ToLowerInvariant();
        }
        internal static Snapshot Exchange(string grant, byte[] body)
        {
            return ExchangeAt(Endpoint, grant, body);
        }
        private static Snapshot ExchangeAt(Uri endpoint, string grant, byte[] body)
        {
            if (endpoint.Scheme != "http" || endpoint.Host != "127.0.0.1" || endpoint.PathAndQuery != "/ovr-toolkit/module")
                throw new InvalidOperationException();
            var request = (HttpWebRequest)WebRequest.Create(endpoint);
            request.Proxy = null;
            request.AllowAutoRedirect = false;
            request.KeepAlive = false;
            request.ServicePoint.Expect100Continue = false;
            request.Timeout = request.ReadWriteTimeout = 1200;
            string nonce = DateTimeOffset.UtcNow.ToUnixTimeSeconds().ToString(System.Globalization.CultureInfo.InvariantCulture)
                + "." + Guid.NewGuid().ToString("N");
            request.Headers["X-Lummix-OVR-Nonce"] = nonce;
            request.Headers["X-Lummix-OVR-Proof"] = Proof(grant, body == null ? "GET" : "POST", nonce, body);
            if (body != null)
            {
                request.Method = "POST";
                request.ContentType = "application/json";
                request.ContentLength = body.Length;
                using (Stream output = request.GetRequestStream()) output.Write(body, 0, body.Length);
            }
            using (var response = (HttpWebResponse)request.GetResponse())
            {
                if (response.ContentLength <= 0 || response.ContentLength > 8192) return null;
                byte[] bytes = new byte[(int)response.ContentLength];
                using (Stream input = response.GetResponseStream())
                {
                    for (int position = 0, count; position < bytes.Length; position += count)
                    {
                        count = input.Read(bytes, position, bytes.Length - position);
                        if (count == 0) return null;
                    }
                }
                string expected = Proof(grant, "response " + (int)response.StatusCode, nonce, bytes);
                if (!String.Equals(response.Headers["X-Lummix-OVR-Proof"], expected, StringComparison.Ordinal)) return null;
                if (body != null || response.StatusCode != HttpStatusCode.OK) return null;
                return (Snapshot)new DataContractJsonSerializer(typeof(Snapshot)).ReadObject(new MemoryStream(bytes));
            }
        }
    }

    internal static class NativeGrant
    {
        // Generic Windows credential scoped to the current Windows account and this add-on.
        private const string Target = "Lummix.OVRToolkit.Wrist.v1";
        [StructLayout(LayoutKind.Sequential)]
        private struct Credential
        {
            internal uint Flags, Type;
            internal IntPtr TargetName, Comment;
            internal System.Runtime.InteropServices.ComTypes.FILETIME LastWritten;
            internal uint BlobSize;
            internal IntPtr Blob;
        }
        [DllImport("Advapi32.dll", EntryPoint = "CredReadW", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern bool ReadCredential(string name, uint type, uint flags, out IntPtr credential);
        [DllImport("Advapi32.dll")]
        private static extern void CredFree(IntPtr credential);
        [DataContract]
        private sealed class Record { [DataMember] public string grant { get; set; } }
        internal static string Read()
        {
            IntPtr pointer;
            if (!ReadCredential(Target, 1, 0, out pointer)) return null;
            try
            {
                var value = (Credential)Marshal.PtrToStructure(pointer, typeof(Credential));
                if (value.BlobSize < 43 || value.BlobSize > 2560 || value.Blob == IntPtr.Zero) return null;
                var bytes = new byte[(int)value.BlobSize];
                Marshal.Copy(value.Blob, bytes, 0, bytes.Length);
                try
                {
                    var record = (Record)new DataContractJsonSerializer(typeof(Record)).ReadObject(new MemoryStream(bytes));
                    return record.grant != null && record.grant.Length == 43 ? record.grant : null;
                }
                finally { Array.Clear(bytes, 0, bytes.Length); }
            }
            finally { CredFree(pointer); }
        }
    }
}
