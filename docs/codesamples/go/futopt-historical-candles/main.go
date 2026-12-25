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

	result, err := client.Futopt().Historical().GetCandles("TXF", &marketdata.FutOptHistoricalCandlesParams{
		ContractMonth: marketdata.String("1!"),
		From:          marketdata.String("2026-08-17"),
		To:            marketdata.String("2026-08-21"),
		Fields:        marketdata.String("open,high,low,close,volume,change"),
	})
	if err != nil {
		log.Fatal(err)
	}
	fmt.Println(result)
}
