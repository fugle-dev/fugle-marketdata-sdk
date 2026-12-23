using Microsoft.VisualStudio.TestTools.UnitTesting;
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Net;
using System.Net.Sockets;
using System.Text;
using System.Threading;
using System.Threading.Tasks;
using FugleMarketData;

namespace MarketdataUniffi.Tests;

/// <summary><c>RequestTimeoutMs</c> of the REST options (#444).</summary>
[TestClass]
public class RestTimeoutTests
{
    /// <summary>Set for the child process of the proxy test.</summary>
    private const string ProxyChild = "MARKETDATA_REQUEST_TIMEOUT_CHILD";

    private static bool _nativeLibraryAvailable = true;

    [ClassInitialize]
    public static void ClassInit(TestContext context)
    {
        try
        {
            using var client = new RestClient("test-api-key");
        }
        catch (Exception ex) when (ex is DllNotFoundException || ex.InnerException is DllNotFoundException)
        {
            _nativeLibraryAvailable = false;
        }
    }

    [TestInitialize]
    public void SkipIfNativeLibraryUnavailable()
    {
        if (!_nativeLibraryAvailable)
        {
            Assert.Inconclusive("Native library not available. Build with: cargo build -p marketdata-uniffi --release");
        }
    }

    /// <summary>Accepts one connection, reads the request and never answers.</summary>
    private sealed class SilentServer : IDisposable
    {
        private readonly TcpListener _listener = new(IPAddress.Loopback, 0);
        private TcpClient? _client;

        public SilentServer()
        {
            _listener.Start();
            Address = $"127.0.0.1:{((IPEndPoint)_listener.LocalEndpoint).Port}";
            Received = Task.Run(async () =>
            {
                _client = await _listener.AcceptTcpClientAsync();
                // The request comes in several writes.
                var head = "";
                var buffer = new byte[256];
                while (!head.Contains("\r\n\r\n"))
                {
                    var n = await _client.GetStream().ReadAsync(buffer, 0, buffer.Length);
                    if (n == 0) break;
                    head += Encoding.ASCII.GetString(buffer, 0, n);
                }
                return head;
            });
        }

        public string Address { get; }

        public Task<string> Received { get; }

        public void Dispose()
        {
            _listener.Stop();
            _client?.Dispose();
        }
    }

    private static async Task AssertTimesOut(string baseUrl, bool blocking)
    {
        using var client = new RestClient(new RestClientOptions
        {
            ApiKey = "k",
            BaseUrl = baseUrl,
            RequestTimeoutMs = 1000,
        });
        var watch = Stopwatch.StartNew();
        MarketDataException? error = null;
        try
        {
            if (blocking) client.Stock.Intraday.GetQuote("2330");
            else await client.Stock.Intraday.GetQuoteAsync("2330");
        }
        catch (MarketDataException ex)
        {
            error = ex;
        }
        watch.Stop();
        Assert.IsNotNull(error, "the request did not fail");
        Assert.AreEqual(3001, error.GetInfo().Code);
        Assert.IsTrue(watch.ElapsedMilliseconds is >= 900 and < 10000, $"took {watch.ElapsedMilliseconds} ms");
    }

    [DataTestMethod]
    [DataRow(true)]
    [DataRow(false)]
    public async Task RequestWithoutAnAnswer_TimesOut(bool blocking)
    {
        using var server = new SilentServer();
        await AssertTimesOut($"http://{server.Address}", blocking);
        StringAssert.StartsWith(await server.Received, "GET /v1.0/stock/intraday/quote/2330 ");
    }

    [DataTestMethod]
    [DataRow(null)]
    [DataRow(10000)]
    public void SlowAnswerWithinTheTimeout_Arrives(int? timeoutMs)
    {
        using var listener = new HttpListener();
        using var probe = new SilentServer();
        var prefix = $"http://{probe.Address}";
        probe.Dispose();
        listener.Prefixes.Add(prefix + "/");
        listener.Start();
        _ = Task.Run(async () =>
        {
            var context = await listener.GetContextAsync();
            await Task.Delay(1200);
            context.Response.ContentType = "application/json";
            context.Response.OutputStream.Write(Encoding.UTF8.GetBytes("{}"), 0, 2);
            context.Response.Close();
        });
        using var client = new RestClient(new RestClientOptions
        {
            ApiKey = "k",
            BaseUrl = prefix,
            RequestTimeoutMs = (ulong?)timeoutMs,
        });
        Assert.AreEqual("{}", client.Stock.Intraday.GetQuote("2330"));
    }

    [TestMethod]
    public void Zero_IsConfigError()
    {
        var ex = Assert.ThrowsException<MarketDataException.ConfigException>(
            () => new RestClient(new RestClientOptions { ApiKey = "k", RequestTimeoutMs = 0 }));
        Assert.AreEqual(1004, ex.GetInfo().Code);
    }

    [DataTestMethod]
    [DataRow(1UL)]
    [DataRow(ulong.MaxValue)]
    public void TheLimits_AreAccepted(ulong timeoutMs)
    {
        using var client = new RestClient(new RestClientOptions { ApiKey = "k", RequestTimeoutMs = timeoutMs });
        Assert.IsNotNull(client.Stock);
    }

    /// <summary>
    /// The native library reads the proxy variables from the environment the
    /// process started with, so the client runs in a second test run.
    /// </summary>
    [TestMethod]
    public async Task ProxyThatDoesNotAnswer_TimesOut()
    {
        using var proxy = new SilentServer();
        var start = new ProcessStartInfo("dotnet")
        {
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            UseShellExecute = false,
        };
        start.ArgumentList.Add("vstest");
        start.ArgumentList.Add(typeof(RestTimeoutTests).Assembly.Location);
        start.ArgumentList.Add($"--TestCaseFilter:FullyQualifiedName~{nameof(ProxyChildProcess)}");
        foreach (var name in new List<string>(start.Environment.Keys))
        {
            if (name.EndsWith("_proxy", StringComparison.OrdinalIgnoreCase)) start.Environment.Remove(name);
        }
        start.Environment[ProxyChild] = "1";
        start.Environment["HTTP_PROXY"] = $"http://{proxy.Address}";

        using var child = Process.Start(start)!;
        var output = child.StandardOutput.ReadToEndAsync();
        var errors = child.StandardError.ReadToEndAsync();
        using var limit = new CancellationTokenSource(TimeSpan.FromSeconds(120));
        try
        {
            await child.WaitForExitAsync(limit.Token);
        }
        catch (OperationCanceledException)
        {
            child.Kill(entireProcessTree: true);
            Assert.Fail("the child process did not end: " + await output + await errors);
        }
        Assert.AreEqual(0, child.ExitCode, await output + await errors);
        Assert.IsTrue(proxy.Received.IsCompleted, "the proxy got no request: " + await output);
        StringAssert.StartsWith(await proxy.Received, "CONNECT proxied.test:8080 ");
    }

    [TestMethod]
    public async Task ProxyChildProcess()
    {
        // Passes outside the child: ProxyThatDoesNotAnswer_TimesOut runs it.
        if (Environment.GetEnvironmentVariable(ProxyChild) == null) return;
        await AssertTimesOut("http://proxied.test:8080", blocking: true);
    }
}
