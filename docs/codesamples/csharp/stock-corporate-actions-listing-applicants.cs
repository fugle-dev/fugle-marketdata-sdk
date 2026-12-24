using System;
using FugleMarketData;
using FugleMarketData.QueryModels.Stock.CorporateActions;

using var client = new RestClient("YOUR_API_KEY");
var result = await client.Stock.CorporateActions.GetListingApplicantsAsync(new CorporateActionsRequest
{
    StartDate = new DateTime(2025, 1, 7),
    EndDate = new DateTime(2026, 1, 7),
});
Console.WriteLine(result);
