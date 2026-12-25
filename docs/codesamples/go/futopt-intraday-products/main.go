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

	result, err := client.Futopt().Intraday().GetProducts("FUTURE", &marketdata.FutOptProductsParams{
		Exchange:     marketdata.String("TAIFEX"),
		ContractType: marketdata.String("S"),
	})
	if err != nil {
		log.Fatal(err)
	}
	fmt.Println(result)
}
