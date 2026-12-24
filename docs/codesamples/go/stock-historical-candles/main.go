package main

import (
	"fmt"
	"log"

	marketdata "github.com/fugle-dev/fugle-marketdata-go/v3"
)

func main() {
	client, err := marketdata.NewFugleRestClient(marketdata.WithApiKey("YOUR_API_KEY"))
	if err != nil {
		log.Fatal(err)
	}
	defer client.Destroy()

	result, err := client.Stock().Historical().GetCandles("0050", &marketdata.StockHistoricalCandlesParams{
		From:   marketdata.String("2023-02-06"),
		To:     marketdata.String("2023-02-08"),
		Fields: marketdata.String("open,high,low,close,volume,change"),
	})
	if err != nil {
		log.Fatal(err)
	}
	fmt.Println(result)
}
