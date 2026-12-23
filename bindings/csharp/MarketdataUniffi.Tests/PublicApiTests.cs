using Microsoft.VisualStudio.TestTools.UnitTesting;
using System;
using System.Linq;

namespace MarketdataUniffi.Tests;

/// <summary>
/// The package shows no type of the binding generator (#443): what it
/// generates is internal, except the types the wrapper's own API uses, which
/// are in <c>FugleMarketData</c>.
/// </summary>
[TestClass]
public class PublicApiTests
{
    /// <summary>Written by scripts/patch-csharp-bindings.py; keep in step with its PUBLIC_TYPES.</summary>
    private static readonly string[] GeneratedTypes =
    {
        "DisconnectInfo", "DisconnectIntent", "ErrorInfo", "ErrorSourceKind", "MarketDataException", "StreamMessage",
    };

    /// <summary>
    /// The hand-written public types directly in <c>FugleMarketData</c>. A new
    /// one is added here on purpose: 3.x keeps it compatible.
    /// </summary>
    private static readonly string[] WrapperTypes =
    {
        "FutOptClient", "FutOptHistoricalClient", "FutOptIntradayClient", "HealthCheckOptions", "IWebSocketListener",
        "MarketDataExceptionExtensions", "MarketDataStreamException", "MessageOverflow", "ReconnectOptions",
        "RestClient", "RestClientOptions", "StockClient", "StockCorporateActionsClient", "StockHistoricalClient",
        "StockIntradayClient", "StockOwnershipClient", "StockSnapshotClient", "StockTechnicalClient",
        "SubscribeOptions", "WebSocketClient", "WebSocketClientOptions", "WebSocketEndpoint",
    };

    private static readonly Type[] Exported = typeof(FugleMarketData.RestClient).Assembly.GetExportedTypes();

    [TestMethod]
    public void EveryPublicType_IsInAFugleMarketDataNamespace()
    {
        var outside = Exported
            .Where(t => t.Namespace != "FugleMarketData" && t.Namespace?.StartsWith("FugleMarketData.", StringComparison.Ordinal) != true)
            .Select(t => t.FullName)
            .OrderBy(n => n, StringComparer.Ordinal)
            .ToArray();

        Assert.AreEqual(0, outside.Length, $"{outside.Length} public types outside FugleMarketData: {string.Join(", ", outside)}");
    }

    [TestMethod]
    public void FugleMarketData_HoldsTheListedTypesOnly()
    {
        var actual = Exported
            .Where(t => t.Namespace == "FugleMarketData" && !t.IsNested)
            .Select(t => t.Name)
            .OrderBy(n => n, StringComparer.Ordinal)
            .ToArray();

        CollectionAssert.AreEqual(
            GeneratedTypes.Concat(WrapperTypes).OrderBy(n => n, StringComparer.Ordinal).ToArray(),
            actual,
            string.Join(", ", actual));
    }

    [TestMethod]
    public void MarketDataException_DerivesFromExceptionDirectly()
    {
        var type = Exported.Single(t => t.Name == "MarketDataException");
        Assert.AreEqual(typeof(Exception), type.BaseType);
    }
}
