using System;
using FugleMarketData;
using FugleMarketData.QueryModels.FuOpt.Intraday;

using var client = new RestClient("YOUR_API_KEY");
var result = await client.FutOpt.Intraday.GetCandlesAsync(
    "TXF1!",
    new CandlesRequest { TimeFrame = CandlesTimeFrame.ThirtyMin });
Console.WriteLine(result);
