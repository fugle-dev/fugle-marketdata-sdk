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

	result, err := client.Stock().CorporateActions().GetCapitalChanges(&marketdata.CorporateActionsParams{
		StartDate: marketdata.String("2025-01-01"),
		EndDate:   marketdata.String("2026-01-09"),
	})
	if err != nil {
		log.Fatal(err)
	}
	fmt.Println(result)
}
