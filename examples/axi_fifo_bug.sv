// Realistic AXI write FIFO demo containing a wrap-around sticky `full` bug
// that causes an AXI handshake deadlock (awvalid == 1 && awready == 0) at T=1420ns
// followed by X-propagation on wdata at T=1480ns.
module axi_fifo #(
    parameter int DEPTH = 8,
    parameter int WIDTH = 32
) (
    input  logic             clk,
    input  logic             rst_n,
    input  logic             awvalid,
    output logic             awready,
    input  logic [WIDTH-1:0] wdata,
    input  logic             rd_en,
    output logic [WIDTH-1:0] rdata,
    output logic             full,
    output logic             empty
);
    logic [WIDTH-1:0] mem [0:DEPTH-1];
    logic [3:0]       wr_ptr;
    logic [3:0]       rd_ptr;
    logic             wr_en;

    assign wr_en   = awvalid && awready;
    assign awready = !full;
    assign empty   = (wr_ptr == rd_ptr);

    always_ff @(posedge clk or negedge rst_n) begin
        if (!rst_n) begin
            wr_ptr <= 4'h0;
            rd_ptr <= 4'h0;
            full   <= 1'b0;
            rdata  <= '0;
        end else begin
            if (wr_en && !full) begin
                mem[wr_ptr[2:0]] <= wdata;
                wr_ptr           <= wr_ptr + 4'h1;
            end

            if (rd_en && !empty) begin
                rdata  <= mem[rd_ptr[2:0]];
                rd_ptr <= rd_ptr + 4'h1;
            end

            // BUG: Sticky full flag after pointer wrap-around!
            // Missing clear condition when rd_en drains an entry without wr_en,
            // and compares full 4-bit pointer equality instead of MSB-inverted index.
            if (wr_en && ((wr_ptr + 4'h1) == {~rd_ptr[3], rd_ptr[2:0]})) begin
                full <= 1'b1;
            end else if (wr_ptr[3] && !rd_en) begin
                full <= 1'b1; // Faulty latch keeps full stuck high after wrap-around
            end
        end
    end
endmodule
