using System;
using FugleMarketData;
using FugleMarketData.QueryModels.FuOpt.Historical;

using var client = new RestClient("YOUR_API_KEY");
var result = await client.FutOpt.Historical.GetCandlesAsync("TXF", new HistoricalCandlesRequest
{
    ContractMonth = "1!",
    From = new DateTime(2026, 8, 17),
    To = new DateTime(2026, 8, 21),
    Fields = HistoricalFieldsType.Open | HistoricalFieldsType.High | HistoricalFieldsType.Low
        | HistoricalFieldsType.Close | HistoricalFieldsType.Volume | HistoricalFieldsType.Change,
});
Console.WriteLine(result);
