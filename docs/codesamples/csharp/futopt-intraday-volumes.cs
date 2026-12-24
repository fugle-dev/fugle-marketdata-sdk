using System;
using FugleMarketData;

using var client = new RestClient("YOUR_API_KEY");
var result = await client.FutOpt.Intraday.GetVolumesAsync("CDF1!");
Console.WriteLine(result);
