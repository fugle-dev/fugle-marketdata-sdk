using System;
using FugleMarketData;
using FugleMarketData.QueryModels.FuOpt.Historical;

using var client = new RestClient("YOUR_API_KEY");
var result = await client.FutOpt.Historical.GetDailyAsync("TXF", new DailyRequest { Date = new DateTime(2026, 10, 2) });
Console.WriteLine(result);
