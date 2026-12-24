using System;
using FugleMarketData;
using FugleMarketData.QueryModels.Stock.Intraday;

using var client = new RestClient("YOUR_API_KEY");
var result = await client.Stock.Intraday.GetTickersAsync(
    TickersType.Equity,
    new TickersRequest { Exchange = ExchangeType.TWSE, IsNormal = true });
Console.WriteLine(result);
