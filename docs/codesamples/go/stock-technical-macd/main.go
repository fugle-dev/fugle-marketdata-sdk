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

	result, err := client.Stock().Technical().GetMacd("2330", 12, 26, 9, &marketdata.TechnicalParams{
		From:      marketdata.String("2024-08-01"),
		To:        marketdata.String("2024-08-10"),
		Timeframe: marketdata.String("D"),
	})
	if err != nil {
		log.Fatal(err)
	}
	fmt.Println(result)
}
