using System;
using FugleMarketData;

using var client = new RestClient("YOUR_API_KEY");
var result = await client.Stock.Intraday.GetTradesAsync("2330");
Console.WriteLine(result);
