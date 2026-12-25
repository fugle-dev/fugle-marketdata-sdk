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

	result, err := client.Stock().Ownership().GetEtfHoldings("0050", &marketdata.OwnershipParams{
		From: marketdata.String("2026-05-21"),
		To:   marketdata.String("2026-05-21"),
	})
	if err != nil {
		log.Fatal(err)
	}
	fmt.Println(result)
}
