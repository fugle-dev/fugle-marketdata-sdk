using System;
using FugleMarketData;
using FugleMarketData.QueryModels;
using FugleMarketData.QueryModels.Stock.History;

using var client = new RestClient("YOUR_API_KEY");
var result = await client.Stock.Historical.GetCandlesAsync("0050", new HistoryCandlesRequest
{
    From = new DateTime(2023, 2, 6),
    To = new DateTime(2023, 2, 8),
    Fields = FieldsType.Open | FieldsType.High | FieldsType.Low
        | FieldsType.Close | FieldsType.Volume | FieldsType.Change,
});
Console.WriteLine(result);
