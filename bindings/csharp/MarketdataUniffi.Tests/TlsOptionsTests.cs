using Microsoft.VisualStudio.TestTools.UnitTesting;
using System;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using System.Threading.Tasks;
using FugleMarketData;
using FugleMarketData.WebsocketClient;

namespace MarketdataUniffi.Tests;

/// <summary>
/// <c>TlsRootCertPem</c> and <c>TlsAcceptInvalidCerts</c> of the REST and
/// WebSocket options (#443), against a server with a private CA.
/// </summary>
[TestClass]
public class TlsOptionsTests
{
    private static readonly byte[] BadPem =
        Encoding.ASCII.GetBytes("-----BEGIN CERTIFICATE-----\nnot base64!!\n-----END CERTIFICATE-----\n");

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

    // ========== REST ==========

    /// <summary>Every credential kind has its own native constructor.</summary>
    private static RestClientOptions Rest(string kind, string? baseUrl) => kind switch
    {
        "apiKey" => new RestClientOptions { ApiKey = "k", BaseUrl = baseUrl },
        "bearerToken" => new RestClientOptions { BearerToken = "k", BaseUrl = baseUrl },
        _ => new RestClientOptions { SdkToken = "k", BaseUrl = baseUrl },
    };

    [DataTestMethod]
    [DataRow("apiKey")]
    [DataRow("bearerToken")]
    [DataRow("sdkToken")]
    public async Task Rest_CustomCa_IsTrusted(string kind)
    {
        using var server = new TlsLoopbackServer();
        var options = Rest(kind, server.HttpsUrl);
        options.TlsRootCertPem = server.CaPem;
        using var client = new RestClient(options);

        Assert.AreEqual("{\"symbol\":\"2330\"}", await client.Stock.Intraday.GetQuoteAsync("2330"));
    }

    [TestMethod]
    public async Task Rest_WithoutTlsOptions_RejectsThePrivateCa()
    {
        using var server = new TlsLoopbackServer();
        using var client = new RestClient(Rest("apiKey", server.HttpsUrl));

        AssertCertificateRejected(typeof(MarketDataException.ConnectionException), await AssertEx.ThrowsAnyAsync(() => client.Stock.Intraday.GetQuoteAsync("2330")));
    }

    [TestMethod]
    public async Task Rest_CustomCa_StillChecksTheHostName()
    {
        using var server = new TlsLoopbackServer("other.example");
        var options = Rest("apiKey", server.HttpsUrl);
        options.TlsRootCertPem = server.CaPem;
        using var client = new RestClient(options);

        AssertCertificateRejected(typeof(MarketDataException.ConnectionException), await AssertEx.ThrowsAnyAsync(() => client.Stock.Intraday.GetQuoteAsync("2330")));
    }

    [DataTestMethod]
    [DataRow("apiKey")]
    [DataRow("bearerToken")]
    [DataRow("sdkToken")]
    public async Task Rest_AcceptInvalidCerts_SkipsEveryCheck(string kind)
    {
        using var server = new TlsLoopbackServer("other.example");
        var options = Rest(kind, server.HttpsUrl);
        options.TlsAcceptInvalidCerts = true;
        using var client = new RestClient(options);

        Assert.AreEqual("{\"symbol\":\"2330\"}", await client.Stock.Intraday.GetQuoteAsync("2330"));
    }

    [DataTestMethod]
    [DataRow("apiKey")]
    [DataRow("bearerToken")]
    [DataRow("sdkToken")]
    public void Rest_MalformedCa_ThrowsConfigErrorWithoutABaseUrl(string kind)
    {
        var options = Rest(kind, null);
        options.TlsRootCertPem = BadPem;

        AssertBadPem(Assert.ThrowsException<MarketDataException.ConfigException>(() => new RestClient(options)));
    }

    [TestMethod]
    public void Rest_PemThatIsNotACertificate_ThrowsConfigError()
    {
        var options = Rest("apiKey", null);
        options.TlsRootCertPem = Encoding.ASCII.GetBytes("-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n");

        var ex = Assert.ThrowsException<MarketDataException.ConfigException>(() => new RestClient(options));
        Assert.AreEqual(1004, ex.GetInfo().Code);
    }

    /// <summary>A certificate in DER has no PEM block (#459).</summary>
    private static byte[] Der(TlsLoopbackServer server)
    {
        using var ca = X509Certificate2.CreateFromPem(Encoding.ASCII.GetString(server.CaPem));
        return ca.RawData;
    }

    [TestMethod]
    public void Rest_DerCa_ThrowsConfigError()
    {
        using var server = new TlsLoopbackServer();
        var options = Rest("apiKey", null);
        options.TlsRootCertPem = Der(server);

        AssertBadPem(Assert.ThrowsException<MarketDataException.ConfigException>(() => new RestClient(options)));
    }

    // ========== WebSocket ==========

    private static WebSocketClientOptions Ws(string baseUrl) => new()
    {
        ApiKey = "k",
        BaseUrl = baseUrl,
        Reconnect = new ReconnectOptions { Enabled = false },
    };

    [TestMethod]
    public async Task WebSocket_CustomCa_IsTrusted()
    {
        using var server = new TlsLoopbackServer();
        var options = Ws(server.WssUrl);
        options.TlsRootCertPem = server.CaPem;
        using var client = new WebSocketClient(options, new TestWebSocketListener());

        await client.ConnectAsync();
        Assert.IsTrue(client.IsConnected);
        await client.DisconnectAsync();
    }

    [TestMethod]
    public async Task WebSocket_WithoutTlsOptions_RejectsThePrivateCa()
    {
        using var server = new TlsLoopbackServer();
        using var client = new WebSocketClient(Ws(server.WssUrl), new TestWebSocketListener());

        AssertCertificateRejected(typeof(MarketDataException.WebSocketException), await AssertEx.ThrowsAnyAsync(() => client.ConnectAsync()));
        Assert.IsFalse(client.IsConnected);
    }

    [TestMethod]
    public async Task WebSocket_CustomCa_StillChecksTheHostName()
    {
        using var server = new TlsLoopbackServer("other.example");
        var options = Ws(server.WssUrl);
        options.TlsRootCertPem = server.CaPem;
        using var client = new WebSocketClient(options, new TestWebSocketListener());

        AssertCertificateRejected(typeof(MarketDataException.WebSocketException), await AssertEx.ThrowsAnyAsync(() => client.ConnectAsync()));
    }

    [TestMethod]
    public async Task WebSocket_AcceptInvalidCerts_SkipsEveryCheck()
    {
        using var server = new TlsLoopbackServer("other.example");
        var options = Ws(server.WssUrl);
        options.TlsAcceptInvalidCerts = true;
        using var client = new WebSocketClient(options, new TestWebSocketListener());

        await client.ConnectAsync();
        Assert.IsTrue(client.IsConnected);
        await client.DisconnectAsync();
    }

    [TestMethod]
    public async Task WebSocket_MalformedCa_ThrowsConfigErrorOnConnect()
    {
        using var server = new TlsLoopbackServer();
        var options = Ws(server.WssUrl);
        options.TlsRootCertPem = BadPem;
        using var client = new WebSocketClient(options, new TestWebSocketListener());

        AssertBadPem(await AssertEx.ThrowsAnyAsync(() => client.ConnectAsync()));
    }

    [TestMethod]
    public async Task WebSocket_DerCa_ThrowsConfigErrorOnConnect()
    {
        using var server = new TlsLoopbackServer();
        var options = Ws(server.WssUrl);
        options.TlsRootCertPem = Der(server);
        using var client = new WebSocketClient(options, new TestWebSocketListener());

        AssertBadPem(await AssertEx.ThrowsAnyAsync(() => client.ConnectAsync()));
    }

    /// <summary>The event-style clients have no TLS setting of their own: they take these options.</summary>
    [TestMethod]
    public async Task EventClient_UsesTheOptionsOfItsFactory()
    {
        using var server = new TlsLoopbackServer();
        var options = Ws(server.WssUrl);
        options.TlsRootCertPem = server.CaPem;
        using var factory = FugleWebsocketClientFactory.Create(options);

        await factory.Stock.Connect();
        Assert.IsTrue(factory.Stock.IsConnected);
        await factory.Stock.Disconnect();
    }

    private static void AssertCertificateRejected(Type type, Exception ex)
    {
        Assert.IsInstanceOfType(ex, type, ex.ToString());
        var info = ((MarketDataException)ex).GetInfo();
        Assert.AreEqual(2013, info.Code, info.Message);
        Assert.AreEqual(ErrorSourceKind.Auth, info.SourceKind);
        StringAssert.Contains(info.Message, "invalid peer certificate");
    }

    private static void AssertBadPem(Exception ex)
    {
        Assert.IsInstanceOfType(ex, typeof(MarketDataException.ConfigException), ex.ToString());
        var info = ((MarketDataException)ex).GetInfo();
        Assert.AreEqual(1004, info.Code);
        StringAssert.Contains(info.Message, "invalid TLS root cert PEM");
    }
}
