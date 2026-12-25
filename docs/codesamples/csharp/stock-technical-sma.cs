using System;
using FugleMarketData;
using FugleMarketData.QueryModels.Stock.History;
using FugleMarketData.QueryModels.Stock.Technical;

using var client = new RestClient("YOUR_API_KEY");
var result = await client.Stock.Technical.GetSmaAsync("2330", new SmaRequest
{
    From = new DateTime(2024, 8, 1),
    To = new DateTime(2024, 8, 10),
    TimeFrame = HistoryTimeFrame.Day,
    Period = 5,
});
Console.WriteLine(result);
