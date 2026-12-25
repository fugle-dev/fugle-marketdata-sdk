using System;
using FugleMarketData;
using FugleMarketData.QueryModels.Stock.History;
using FugleMarketData.QueryModels.Stock.Technical;

using var client = new RestClient("YOUR_API_KEY");
var result = await client.Stock.Technical.GetRsiAsync("2330", new RsiRequest
{
    From = new DateTime(2024, 8, 1),
    To = new DateTime(2024, 8, 10),
    TimeFrame = HistoryTimeFrame.Day,
    Period = 6,
});
Console.WriteLine(result);
