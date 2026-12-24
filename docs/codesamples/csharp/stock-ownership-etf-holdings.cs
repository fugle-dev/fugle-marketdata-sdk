using System;
using FugleMarketData;
using FugleMarketData.QueryModels.Stock.Ownership;

using var client = new RestClient("YOUR_API_KEY");
var result = await client.Stock.Ownership.GetEtfHoldingsAsync("0050", new OwnershipRequest
{
    From = new DateTime(2026, 5, 21),
    To = new DateTime(2026, 5, 21),
});
Console.WriteLine(result);
