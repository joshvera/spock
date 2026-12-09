import Foundation

/// Each test attempt owns a value recorder. Appending copies observed values;
/// it never computes the model's next state or holds a reference to the warehouse.
struct TraceRecorder {
    private var records: [Record]

    init(reading warehouse: Warehouse) {
        records = [Record(action: nil, args: nil, state: warehouse.observed())]
    }

    mutating func record(_ action: LedgerAction, of warehouse: Warehouse) {
        records.append(Record(action: action.rawValue, args: [], state: warehouse.observed()))
    }

    var states: [LedgerState] { records.map(\.state) }
    var lineCount: Int { records.count }

    func ndjson() throws -> Data {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        var data = Data()
        for record in records {
            data.append(try encoder.encode(record))
            data.append(0x0A)
        }
        return data
    }

    private struct Record: Encodable {
        let action: String?
        let args: [String]?
        let state: LedgerState
    }
}
