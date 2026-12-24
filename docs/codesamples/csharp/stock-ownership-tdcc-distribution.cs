using System;
using FugleMarketData;
using FugleMarketData.QueryModels.Stock.Ownership;

using var client = new RestClient("YOUR_API_KEY");
var result = await client.Stock.Ownership.GetTdccDistributionAsync("2330", new OwnershipRequest
{
    From = new DateTime(2026, 8, 7),
    To = new DateTime(2026, 8, 7),
});
Console.WriteLine(result);
