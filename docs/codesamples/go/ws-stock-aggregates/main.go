package main

import (
	"fmt"
	"log"

	marketdata "github.com/fugle-dev/fugle-marketdata-go/v3"
)

func main() {
	client, err := marketdata.NewFugleWebSocketClient(marketdata.WithApiKey("YOUR_API_KEY"))
	if err != nil {
		log.Fatal(err)
	}
	defer client.Close()

	if err := client.Connect(); err != nil {
		log.Fatal(err)
	}
	if err := client.Subscribe("aggregates", "2330"); err != nil {
		log.Fatal(err)
	}

	// Runs until you stop it (Ctrl+C).
	for message := range client.Messages() {
		fmt.Println(message.Raw)
	}
}
