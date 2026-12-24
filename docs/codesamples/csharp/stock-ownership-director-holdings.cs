using System;
using FugleMarketData;
using FugleMarketData.QueryModels.Stock.Ownership;

using var client = new RestClient("YOUR_API_KEY");
var result = await client.Stock.Ownership.GetDirectorHoldingsAsync("2330", new OwnershipRequest
{
    From = new DateTime(2026, 7, 1),
    To = new DateTime(2026, 8, 1),
});
Console.WriteLine(result);
