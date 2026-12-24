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

	result, err := client.Stock().Intraday().GetTickers("EQUITY", &marketdata.StockTickersParams{
		Exchange: marketdata.String("TWSE"),
		IsNormal: marketdata.Bool(true),
	})
	if err != nil {
		log.Fatal(err)
	}
	fmt.Println(result)
}
