using System;
using FugleMarketData;
using FugleMarketData.QueryModels.FuOpt;
using FugleMarketData.QueryModels.FuOpt.Intraday;

using var client = new RestClient("YOUR_API_KEY");
var result = await client.FutOpt.Intraday.GetProductsAsync(
    FutOptType.Future,
    new ProductsRequest { Exchange = FutOptExchangeType.TaiFex, ContractType = ContractType.S });
Console.WriteLine(result);
