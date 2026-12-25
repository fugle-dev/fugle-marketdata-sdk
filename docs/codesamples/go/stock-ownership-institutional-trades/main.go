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

	result, err := client.Stock().Ownership().GetInstitutionalTrades("2330", &marketdata.OwnershipParams{
		From: marketdata.String("2026-08-13"),
		To:   marketdata.String("2026-08-13"),
	})
	if err != nil {
		log.Fatal(err)
	}
	fmt.Println(result)
}
