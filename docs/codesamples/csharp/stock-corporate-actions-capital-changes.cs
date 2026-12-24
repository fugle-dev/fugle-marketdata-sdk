using System;
using FugleMarketData;
using FugleMarketData.QueryModels.Stock.CorporateActions;

using var client = new RestClient("YOUR_API_KEY");
var result = await client.Stock.CorporateActions.GetCapitalChangesAsync(new CorporateActionsRequest
{
    StartDate = new DateTime(2025, 1, 1),
    EndDate = new DateTime(2026, 1, 9),
});
Console.WriteLine(result);
