using System;
using FugleMarketData;
using FugleMarketData.QueryModels.FuOpt;
using FugleMarketData.QueryModels.FuOpt.Intraday;

using var client = new RestClient("YOUR_API_KEY");
var result = await client.FutOpt.Intraday.GetTickersAsync(
    FutOptType.Future,
    new TickersRequest { Exchange = FutOptExchangeType.TaiFex, Product = "TXF" });
Console.WriteLine(result);
