using System;
using System.IO;
using System.Net;
using System.Net.Security;
using System.Net.Sockets;
using System.Net.WebSockets;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using System.Threading;
using System.Threading.Tasks;

namespace MarketdataUniffi.Tests;

/// <summary>
/// An HTTPS / WSS server on 127.0.0.1 whose certificate a private CA issued,
/// made for this instance. It answers a request with <c>{"symbol":"2330"}</c>
/// and a WebSocket's first frame with <c>authenticated</c>.
/// </summary>
internal sealed class TlsLoopbackServer : IDisposable
{
    private readonly TcpListener _listener = new(IPAddress.Loopback, 0);
    private readonly CancellationTokenSource _cts = new();
    private readonly X509Certificate2 _certificate;

    /// <param name="host">The host the certificate is for.</param>
    public TlsLoopbackServer(string host = "127.0.0.1")
    {
        using var caKey = RSA.Create(2048);
        var now = DateTimeOffset.UtcNow;
        var caRequest = new CertificateRequest("CN=Test CA", caKey, HashAlgorithmName.SHA256, RSASignaturePadding.Pkcs1);
        caRequest.CertificateExtensions.Add(new X509BasicConstraintsExtension(true, false, 0, true));
        using var ca = caRequest.CreateSelfSigned(now.AddDays(-1), now.AddDays(1));
        CaPem = Encoding.ASCII.GetBytes(ca.ExportCertificatePem());

        using var key = RSA.Create(2048);
        var request = new CertificateRequest("CN=loopback", key, HashAlgorithmName.SHA256, RSASignaturePadding.Pkcs1);
        var names = new SubjectAlternativeNameBuilder();
        if (IPAddress.TryParse(host, out var ip)) names.AddIpAddress(ip);
        else names.AddDnsName(host);
        request.CertificateExtensions.Add(names.Build());
        request.CertificateExtensions.Add(new X509BasicConstraintsExtension(false, false, 0, true));
        using var issued = request.Create(ca, now.AddHours(-1), now.AddHours(12), RandomNumberGenerator.GetBytes(8));
        using var withKey = issued.CopyWithPrivateKey(key);
        // SslStream on Windows and macOS cannot use an in-memory key.
        _certificate = new X509Certificate2(withKey.Export(X509ContentType.Pkcs12));

        _listener.Start();
        _ = Task.Run(AcceptLoop);
    }

    /// <summary>The CA's certificate, as the bytes of a PEM file.</summary>
    public byte[] CaPem { get; }

    private string Authority => $"127.0.0.1:{((IPEndPoint)_listener.LocalEndpoint).Port}";

    public string HttpsUrl => $"https://{Authority}";

    public string WssUrl => $"wss://{Authority}";

    private async Task AcceptLoop()
    {
        while (!_cts.IsCancellationRequested)
        {
            TcpClient client;
            try { client = await _listener.AcceptTcpClientAsync(_cts.Token).ConfigureAwait(false); }
            catch { return; }
            _ = Task.Run(() => Serve(client));
        }
    }

    private async Task Serve(TcpClient client)
    {
        try
        {
            using var _ = client;
            using var tls = new SslStream(client.GetStream());
            await tls.AuthenticateAsServerAsync(_certificate).ConfigureAwait(false);

            var key = await ReadRequest(tls).ConfigureAwait(false);
            if (key == null)
            {
                await Write(tls, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 17\r\nConnection: close\r\n\r\n{\"symbol\":\"2330\"}").ConfigureAwait(false);
                return;
            }

            var accept = Convert.ToBase64String(SHA1.HashData(Encoding.ASCII.GetBytes(key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11")));
            await Write(tls, $"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n").ConfigureAwait(false);
            using var socket = WebSocket.CreateFromStream(tls, new WebSocketCreationOptions { IsServer = true });
            var buffer = new byte[4096];
            await socket.ReceiveAsync(buffer.AsMemory(), _cts.Token).ConfigureAwait(false);
            await socket.SendAsync(Encoding.UTF8.GetBytes("{\"event\":\"authenticated\",\"data\":{}}"), WebSocketMessageType.Text, true, _cts.Token).ConfigureAwait(false);
            while ((await socket.ReceiveAsync(buffer.AsMemory(), _cts.Token).ConfigureAwait(false)).MessageType != WebSocketMessageType.Close) { }
            await socket.CloseOutputAsync(WebSocketCloseStatus.NormalClosure, null, _cts.Token).ConfigureAwait(false);
        }
        catch
        {
            // The client refused the certificate or hung up.
        }
    }

    /// <summary>Read a request's head; returns its Sec-WebSocket-Key, or null.</summary>
    private static async Task<string?> ReadRequest(Stream stream)
    {
        using var reader = new StreamReader(stream, Encoding.ASCII, false, 1024, leaveOpen: true);
        string? key = null;
        while (await reader.ReadLineAsync().ConfigureAwait(false) is { Length: > 0 } line)
        {
            const string name = "Sec-WebSocket-Key:";
            if (line.StartsWith(name, StringComparison.OrdinalIgnoreCase)) key = line[name.Length..].Trim();
        }
        return key;
    }

    private static Task Write(Stream stream, string text) => stream.WriteAsync(Encoding.ASCII.GetBytes(text)).AsTask();

    public void Dispose()
    {
        _cts.Cancel();
        _listener.Stop();
        _certificate.Dispose();
    }
}
