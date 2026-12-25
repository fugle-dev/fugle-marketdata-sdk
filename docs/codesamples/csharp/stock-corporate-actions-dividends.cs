using System;
using FugleMarketData;
using FugleMarketData.QueryModels.Stock.CorporateActions;

using var client = new RestClient("YOUR_API_KEY");
var result = await client.Stock.CorporateActions.GetDividendsAsync(new CorporateActionsRequest
{
    StartDate = new DateTime(2025, 8, 26),
    EndDate = new DateTime(2026, 1, 8),
});
Console.WriteLine(result);
