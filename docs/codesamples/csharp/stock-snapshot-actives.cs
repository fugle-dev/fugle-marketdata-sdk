using System;
using FugleMarketData;
using FugleMarketData.QueryModels;

using var client = new RestClient("YOUR_API_KEY");
var result = await client.Stock.Snapshot.GetActivesAsync(MarketType.TSE, TradeType.Value);
Console.WriteLine(result);
