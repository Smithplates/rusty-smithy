$version: "2.1"

namespace example.weather

use example.types#City
use example.types#Station

structure Forecast {
    station: Station
    city: City
    summary: Summary
    temperature: Double
    label: String
}

string String

string Summary
