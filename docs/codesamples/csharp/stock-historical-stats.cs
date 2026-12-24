using System;
using FugleMarketData;

using var client = new RestClient("YOUR_API_KEY");
var result = await client.Stock.Historical.GetStatsAsync("0050");
Console.WriteLine(result);
