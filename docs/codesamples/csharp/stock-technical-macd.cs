using System;
using FugleMarketData;
using FugleMarketData.QueryModels.Stock.History;
using FugleMarketData.QueryModels.Stock.Technical;

using var client = new RestClient("YOUR_API_KEY");
var result = await client.Stock.Technical.GetMacdAsync("2330", new MacdRequest
{
    From = new DateTime(2024, 8, 1),
    To = new DateTime(2024, 8, 10),
    TimeFrame = HistoryTimeFrame.Day,
    Fast = 12,
    Slow = 26,
    Signal = 9,
});
Console.WriteLine(result);
