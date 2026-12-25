using System;
using FugleMarketData;
using FugleMarketData.QueryModels;

using var client = new RestClient("YOUR_API_KEY");
var result = await client.Stock.Snapshot.GetMoversAsync(MarketType.TSE, DirectionType.Up, ChangeType.Percent);
Console.WriteLine(result);
